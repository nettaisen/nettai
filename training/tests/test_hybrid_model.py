"""Tests for HybridModel forward pass, CSR unpacking, safetensors export, and Rust parity."""

from __future__ import annotations

import json
from pathlib import Path

import numpy as np
import pytest
import torch

from nettai_ai.hybrid_model import (
    DEFAULT_LEVELS,
    HybridModel,
    MODEL_SIZES,
    fit_input_norm,
    parse_hybrid_spec,
    save_hybrid_weights,
    unpack_csr_batch,
)


def _mock_raw_spec() -> dict:
    return {
        "hash": "0123456789abcdef",
        "buckets": 128,
        "fight_actions": 20,
        "opp_actions": 20,
        "screen_actions": 17,
        "form_entries": 5,
        "chip_tokens": {"hand": (0, 6), "used": (6, 1)},
        "sets": {
            "general": {"count": 1, "width": 24, "ids": 4},
            "panels": {"count": 18, "width": 10, "ids": 2},
            "objects": {"count": 8, "width": 14, "ids": 6},
            "chips": {"count": 7, "width": 16, "ids": 2},
            "slots": {"count": 12, "width": 16, "ids": 2},
            "rules": {"count": 16, "width": 6, "ids": 4},
            "forms": {"count": 4, "width": 8, "ids": 2},
        },
    }


def _mock_csr_batch(raw_spec: dict, n: int = 8) -> dict:
    rng = np.random.default_rng(42)
    offsets, pos, x, ids = {}, {}, {}, {}
    for name, info in raw_spec["sets"].items():
        c, w, idc = info["count"], info["width"], info["ids"]
        offs = [0]
        ps, xs, idl = [], [], []
        for _ in range(n):
            k = 1 if name == "general" else (c if name == "panels" else int(rng.integers(0, min(4, c) + 1)))
            chosen = np.sort(rng.choice(c, size=k, replace=False)).astype(np.uint8) if k > 0 else np.zeros((0,), dtype=np.uint8)
            ps.append(chosen)
            xs.append(rng.normal(size=(k, w)).astype(np.float32))
            idl.append(rng.integers(0, raw_spec["buckets"], size=(k, idc), dtype=np.int32))
            offs.append(offs[-1] + k)
        offsets[name] = np.array(offs, dtype=np.int32)
        pos[name] = np.concatenate(ps) if ps else np.zeros((0,), dtype=np.uint8)
        x[name] = np.concatenate(xs, axis=0) if xs else np.zeros((0, w), dtype=np.float32)
        ids[name] = np.concatenate(idl, axis=0) if idl else np.zeros((0, idc), dtype=np.int32)
    return {
        "n": n,
        "offsets": offsets,
        "pos": pos,
        "x": x,
        "ids": ids,
    }


def test_hybrid_model_forward_and_export(tmp_path: Path) -> None:
    raw = _mock_raw_spec()
    spec = parse_hybrid_spec(raw)
    model = HybridModel(spec, MODEL_SIZES["tiny"])
    batch = _mock_csr_batch(raw, n=6)
    fit_input_norm(model, [batch])
    obs = unpack_csr_batch(batch, np.arange(6), spec, torch.device("cpu"))
    value, hp_delta, fight, opp, screen = model(obs)
    assert value.shape == (6,)
    assert hp_delta.shape == (6,)
    assert fight.shape == (6, 20)
    assert opp.shape == (6, 20)
    assert screen.shape == (6, 17)
    assert torch.all(value >= -1.0) and torch.all(value <= 1.0)
    assert torch.isfinite(value).all()
    assert torch.isfinite(fight).all()
    assert torch.isfinite(opp).all()
    # Loss backprop check
    loss = value.pow(2).mean() + hp_delta.pow(2).mean() + fight.pow(2).mean() + opp.pow(2).mean()
    loss.backward()
    assert any(p.grad is not None and p.grad.abs().sum() > 0 for p in model.parameters())

    out_path = tmp_path / "hybrid.safetensors"
    save_hybrid_weights(model, out_path, levels=DEFAULT_LEVELS, k=4)
    assert out_path.exists() and out_path.stat().st_size > 1000


def test_pytorch_rust_hybrid_parity(tmp_path: Path) -> None:
    """Verify HybridModel (PyTorch) matches HybridNet (Rust) within 1e-4 on real EXE6 observations."""
    nettai_gym = pytest.importorskip("nettai_gym")
    if not hasattr(nettai_gym, "hybrid_spec"):
        pytest.skip("nettai_gym built without hybrid bindings")

    raw_spec = nettai_gym.hybrid_spec()
    spec = parse_hybrid_spec(raw_spec)
    torch.manual_seed(12345)
    model = HybridModel(spec, MODEL_SIZES["tiny"])
    # Widen weights slightly so every head produces non-trivial values.
    with torch.no_grad():
        for p in model.parameters():
            p.mul_(2.0)

    pool = nettai_gym.HybridPool(games=["exe6"], threads=1, max_fight_ticks=1200)
    batch = pool.collect(
        rounds=1,
        seat0={"kind": "heuristic", "level": "normal"},
        seat1={"kind": "bot", "name": "masher"},
        seed=99,
        delay=(8, 12),
        k=4,
        record_seats=(True, False),
        fight_sample_rate=0.5,
    )
    assert batch["n"] >= 4
    fit_input_norm(model, [batch])
    model.eval()

    wpath = tmp_path / "parity.safetensors"
    save_hybrid_weights(model, wpath, levels=DEFAULT_LEVELS, k=4)

    # Pick both fight and screen indices.
    phase = batch["phase"]
    fight_idxs = np.where(phase == 1)[0][:3]
    screen_idxs = np.where(phase == 2)[0][:3]
    idxs = np.concatenate([fight_idxs, screen_idxs])
    assert len(idxs) >= 2

    obs = unpack_csr_batch(batch, idxs, spec, torch.device("cpu"))
    with torch.no_grad():
        py_v, py_hp, py_fight, py_opp, py_screen = model(obs)
        py_fl = model.forward_fast_leaf(obs)

    for row, idx in enumerate(idxs):
        rs = nettai_gym.hybrid_rust_forward(str(wpath), batch, int(idx))
        assert abs(float(py_v[row]) - float(rs["value"])) < 1e-4
        assert abs(float(py_hp[row]) - float(rs["hp_delta"])) < 1e-4
        assert abs(float(model._last_v_hand[row]) - float(rs["v_hand"])) < 1e-4
        assert np.max(np.abs(py_fl[row].numpy() - rs["fast_leaf"])) < 1e-4
        assert np.max(np.abs(py_fight[row].numpy() - rs["fight"])) < 1e-4
        assert np.max(np.abs(py_opp[row].numpy() - rs["opp"])) < 1e-4
        py_sc = py_screen[row].numpy()
        rs_sc = rs["screen"]
        assert np.array_equal(np.isneginf(py_sc), np.isneginf(rs_sc))
        fin = np.isfinite(py_sc)
        if fin.any():
            assert np.max(np.abs(py_sc[fin] - rs_sc[fin])) < 1e-4

