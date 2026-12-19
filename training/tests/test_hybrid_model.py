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
    """Verify HybridModel (PyTorch) matches Network (Rust) within 1e-4 on real EXE6 observations."""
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


def test_pytorch_rust_state_eval_parity(tmp_path: Path) -> None:
    """Verify StateEval (PyTorch) matches StateEval (Rust) within 1e-4 on real observations."""
    nettai_gym = pytest.importorskip("nettai_gym")
    if not hasattr(nettai_gym, "hybrid_spec"):
        pytest.skip("nettai_gym built without hybrid bindings")

    raw_spec = nettai_gym.hybrid_spec()
    spec = parse_hybrid_spec(raw_spec)
    torch.manual_seed(54321)
    model = HybridModel(spec, MODEL_SIZES["tiny"], use_state_eval=True)
    with torch.no_grad():
        for p in model.parameters():
            p.mul_(2.0)

    pool = nettai_gym.HybridPool(games=["exe6", "exe5"], threads=2, max_fight_ticks=1200)
    batch = pool.collect(
        rounds=2,
        seat0={"kind": "heuristic", "level": "normal"},
        seat1={"kind": "bot", "name": "masher"},
        seed=101,
        delay=(8, 12),
        k=4,
        record_seats=(True, False),
        fight_sample_rate=0.5,
    )
    assert batch["n"] >= 4
    fit_input_norm(model, [batch])
    model.eval()

    wpath = tmp_path / "state_eval_parity.safetensors"
    save_hybrid_weights(model, wpath, levels=DEFAULT_LEVELS, k=4)

    phase = batch["phase"]
    fight_idxs = np.where(phase == 1)[0][:4]
    screen_idxs = np.where(phase == 2)[0][:4]
    idxs = np.concatenate([fight_idxs, screen_idxs])
    assert len(idxs) >= 2

    obs = unpack_csr_batch(batch, idxs, spec, torch.device("cpu"))
    with torch.no_grad():
        py_se = model.forward_state_eval(obs)

    for row, idx in enumerate(idxs):
        rs = nettai_gym.hybrid_rust_forward(str(wpath), batch, int(idx))
        assert rs["state_eval"] is not None
        assert np.max(np.abs(py_se[row].numpy() - rs["state_eval"])) < 1e-4


def test_pytorch_rust_state_eval_v2_parity(tmp_path):
    """Verify StateEval v2 (reserve avail_forms + decoupled eval_lt_*) matches Rust bit-for-bit."""
    nettai_gym = pytest.importorskip("nettai_gym")
    torch.manual_seed(17)
    spec = parse_hybrid_spec(nettai_gym.hybrid_spec())
    model = HybridModel(spec, MODEL_SIZES["tiny"], use_state_eval_v2=True)
    with torch.no_grad():
        for p in model.parameters():
            p.mul_(2.0)

    pool = nettai_gym.HybridPool(games=["exe6"], threads=2, max_fight_ticks=1200)
    batch = pool.collect(
        rounds=8,
        seat0={"kind": "heuristic", "level": "normal"},
        seat1={"kind": "bot", "name": "masher"},
        seed=101,
        delay=(8, 12),
        k=4,
        record_seats=(True, False),
        fight_sample_rate=0.5,
    )
    assert batch["n"] >= 4
    fit_input_norm(model, [batch])
    model.eval()

    wpath = tmp_path / "state_eval_v2_parity.safetensors"
    save_hybrid_weights(model, wpath, levels=DEFAULT_LEVELS, k=4)

    phase = batch["phase"]
    all_fight = np.where(phase == 1)[0]
    all_obs = unpack_csr_batch(batch, all_fight, spec, torch.device("cpu"))
    has_r2 = (all_obs["mask"]["forms"] & (all_obs["x"]["forms"][..., 2] > 0.5)).any(dim=1).numpy()
    fight_r2 = all_fight[has_r2][:4]
    assert len(fight_r2) >= 1, "expected reserve forms (role==2) on EXE6 MegaMan fight rows"
    screen_idxs = np.where(phase == 2)[0][:4]
    idxs = np.concatenate([fight_r2, screen_idxs])

    obs = unpack_csr_batch(batch, idxs, spec, torch.device("cpu"))

    with torch.no_grad():
        py_se = model.forward_state_eval(obs)
        py_lt = model.forward_state_eval_lt(obs)

    for row, idx in enumerate(idxs):
        rs = nettai_gym.hybrid_rust_forward(str(wpath), batch, int(idx))
        assert rs["state_eval"] is not None
        assert rs["state_eval_lt"] is not None
        assert np.max(np.abs(py_se[row].numpy() - rs["state_eval"])) < 1e-4
        assert np.max(np.abs(py_lt[row].numpy() - rs["state_eval_lt"])) < 1e-4


def test_pytorch_rust_state_eval_v3_parity(tmp_path):
    """Verify StateEval v3 identity warm-start AND non-zero FiLM PyTorch <-> Rust parity."""
    nettai_gym = pytest.importorskip("nettai_gym")
    torch.manual_seed(29)
    spec = parse_hybrid_spec(nettai_gym.hybrid_spec())
    m_v2 = HybridModel(spec, MODEL_SIZES["tiny"], use_state_eval_v2=True)
    m_v3 = HybridModel(spec, MODEL_SIZES["tiny"], use_state_eval_v3=True)
    m_v3.load_state_dict(m_v2.state_dict(), strict=False)
    m_v2.eval()
    m_v3.eval()

    pool = nettai_gym.HybridPool(games=["exe6"], threads=2, max_fight_ticks=1200)
    batch = pool.collect(
        rounds=8,
        seat0={"kind": "heuristic", "level": "normal"},
        seat1={"kind": "bot", "name": "masher"},
        seed=101,
        delay=(8, 12),
        k=4,
        record_seats=(True, False),
        fight_sample_rate=0.5,
    )
    assert batch["n"] >= 4
    phase = batch["phase"]
    all_fight = np.where(phase == 1)[0]
    all_obs = unpack_csr_batch(batch, all_fight, spec, torch.device("cpu"))
    has_r2 = (all_obs["mask"]["forms"] & (all_obs["x"]["forms"][..., 2] > 0.5)).any(dim=1).numpy()
    fight_r2 = all_fight[has_r2][:4]
    screen_idxs = np.where(phase == 2)[0][:4]
    idxs = np.concatenate([fight_r2, screen_idxs])
    obs = unpack_csr_batch(batch, idxs, spec, torch.device("cpu"))

    # 1. Exact identity warm-start from v2 when eval_film_hand/form are zero-initialized.
    with torch.no_grad():
        assert torch.allclose(m_v2.forward_state_eval(obs), m_v3.forward_state_eval(obs), atol=1e-6)
        assert torch.allclose(m_v2.forward_state_eval_lt(obs), m_v3.forward_state_eval_lt(obs), atol=1e-6)

        # 2. Populate non-zero FiLM weights/biases and check exact PyTorch <-> Rust parity.
        for mod in (m_v3.eval_film_ctx, m_v3.eval_film_hand, m_v3.eval_film_form):
            mod.weight.normal_(0.0, 0.35)
            mod.bias.normal_(0.0, 0.15)
        for p in m_v3.parameters():
            p.mul_(1.5)
        py_se = m_v3.forward_state_eval(obs)
        py_lt = m_v3.forward_state_eval_lt(obs)

    wpath = tmp_path / "state_eval_v3_parity.safetensors"
    save_hybrid_weights(m_v3, wpath, levels=DEFAULT_LEVELS, k=4)
    for row, idx in enumerate(idxs):
        rs = nettai_gym.hybrid_rust_forward(str(wpath), batch, int(idx))
        assert rs["state_eval"] is not None
        assert rs["state_eval_lt"] is not None
        assert np.max(np.abs(py_se[row].numpy() - rs["state_eval"])) < 1e-4
        assert np.max(np.abs(py_lt[row].numpy() - rs["state_eval_lt"])) < 1e-4


def test_pytorch_rust_state_eval_v4_parity(tmp_path):
    """Verify StateEval v4 lossless v3->v4 warm-start AND non-zero folder FiLM + folder_max PyTorch <-> Rust parity."""
    nettai_gym = pytest.importorskip("nettai_gym")
    torch.manual_seed(37)
    spec = parse_hybrid_spec(nettai_gym.hybrid_spec())
    m_v3 = HybridModel(spec, MODEL_SIZES["tiny"], use_state_eval_v3=True)
    m_v4 = HybridModel(spec, MODEL_SIZES["tiny"], use_state_eval_v4=True)
    with torch.no_grad():
        for mod in (m_v3.eval_film_ctx, m_v3.eval_film_hand, m_v3.eval_film_form):
            mod.weight.normal_(0.0, 0.25)
            mod.bias.normal_(0.0, 0.10)
        st3 = m_v3.state_dict()
        st4 = m_v4.state_dict()
        for k, v in st3.items():
            if k in ("eval_fc1.weight", "eval_lt_fc1.weight"):
                st4[k][:, : v.shape[1]].copy_(v)
                st4[k][:, v.shape[1] :].zero_()
            elif k in st4 and st4[k].shape == v.shape:
                st4[k].copy_(v)
        m_v4.load_state_dict(st4)
    m_v3.eval()
    m_v4.eval()

    pool = nettai_gym.HybridPool(games=["exe6"], threads=2, max_fight_ticks=1200)
    batch = pool.collect(
        rounds=8,
        seat0={"kind": "heuristic", "level": "normal"},
        seat1={"kind": "bot", "name": "masher"},
        seed=109,
        delay=(8, 12),
        k=4,
        record_seats=(True, False),
        fight_sample_rate=0.5,
    )
    assert batch["n"] >= 4
    phase = batch["phase"]
    fight_idxs = np.where(phase == 1)[0][:6]
    screen_idxs = np.where(phase == 2)[0][:4]
    idxs = np.concatenate([fight_idxs, screen_idxs])
    obs = unpack_csr_batch(batch, idxs, spec, torch.device("cpu"))
    assert obs["mask"]["own_folder"].any(), "test states must include own_folder tokens"

    # 1. Exact identity warm-start from v3 when eval_film_folder & new folder_max columns are zero.
    with torch.no_grad():
        assert torch.allclose(m_v3.forward_state_eval(obs), m_v4.forward_state_eval(obs), atol=1e-5)
        assert torch.allclose(m_v3.forward_state_eval_lt(obs), m_v4.forward_state_eval_lt(obs), atol=1e-5)

        # 2. Populate non-zero folder FiLM + folder_max weights and verify exact PyTorch <-> Rust parity.
        m_v4.eval_film_folder.weight.normal_(0.0, 0.35)
        m_v4.eval_film_folder.bias.normal_(0.0, 0.15)
        m_v4.eval_fc1.weight[:, -24:].normal_(0.0, 0.25)
        m_v4.eval_lt_fc1.weight[:, -24:].normal_(0.0, 0.25)
        for p in m_v4.parameters():
            p.mul_(1.2)
        py_se = m_v4.forward_state_eval(obs)
        py_lt = m_v4.forward_state_eval_lt(obs)

    wpath = tmp_path / "state_eval_v4_parity.safetensors"
    save_hybrid_weights(m_v4, wpath, levels=DEFAULT_LEVELS, k=4)
    for row, idx in enumerate(idxs):
        rs = nettai_gym.hybrid_rust_forward(str(wpath), batch, int(idx))
        assert rs["state_eval"] is not None
        assert rs["state_eval_lt"] is not None
        assert np.max(np.abs(py_se[row].numpy() - rs["state_eval"])) < 1e-4
        assert np.max(np.abs(py_lt[row].numpy() - rs["state_eval_lt"])) < 1e-4


def test_pytorch_rust_state_eval_v5_parity(tmp_path):
    """Verify StateEval v5 lossless v4->v5 warm-start AND non-zero Navi-split + navi FiLM PyTorch <-> Rust parity."""
    nettai_gym = pytest.importorskip("nettai_gym")
    torch.manual_seed(53)
    spec = parse_hybrid_spec(nettai_gym.hybrid_spec())
    m_v4 = HybridModel(spec, MODEL_SIZES["tiny"], use_state_eval_v4=True)
    m_v5 = HybridModel(spec, MODEL_SIZES["tiny"], use_state_eval_v5=True)
    with torch.no_grad():
        for mod in (m_v4.eval_film_ctx, m_v4.eval_film_hand, m_v4.eval_film_form, m_v4.eval_film_folder):
            mod.weight.normal_(0.0, 0.25)
            mod.bias.normal_(0.0, 0.10)
        st4 = m_v4.state_dict()
        st5 = m_v5.state_dict()
        for k, v in st4.items():
            if k in ("eval_fc1.weight", "eval_lt_fc1.weight"):
                st5[k][:, : v.shape[1]].copy_(v)
                st5[k][:, v.shape[1] :].zero_()
            elif k in st5 and st5[k].shape == v.shape:
                st5[k].copy_(v)
        m_v5.load_state_dict(st5)
    m_v4.eval()
    m_v5.eval()

    pool = nettai_gym.HybridPool(games=["exe6"], threads=2, max_fight_ticks=1200)
    batch = pool.collect(
        rounds=8,
        seat0={"kind": "heuristic", "level": "normal"},
        seat1={"kind": "bot", "name": "masher"},
        seed=211,
        delay=(8, 12),
        k=4,
        record_seats=(True, False),
        fight_sample_rate=0.5,
    )
    assert batch["n"] >= 4
    phase = batch["phase"]
    fight_idxs = np.where(phase == 1)[0][:6]
    screen_idxs = np.where(phase == 2)[0][:4]
    idxs = np.concatenate([fight_idxs, screen_idxs])
    obs = unpack_csr_batch(batch, idxs, spec, torch.device("cpu"))
    assert obs["mask"]["objects"].any(), "test states must include object tokens"

    # 1. Exact identity warm-start from v4 when eval_film_navi & new navi_split columns are zero.
    with torch.no_grad():
        assert torch.allclose(m_v4.forward_state_eval(obs), m_v5.forward_state_eval(obs), atol=1e-5)
        assert torch.allclose(m_v4.forward_state_eval_lt(obs), m_v5.forward_state_eval_lt(obs), atol=1e-5)

        # 2. Populate non-zero navi FiLM + navi_split weights and verify exact PyTorch <-> Rust parity.
        m_v5.eval_film_navi.weight.normal_(0.0, 0.30)
        m_v5.eval_film_navi.bias.normal_(0.0, 0.12)
        m_v5.eval_fc1.weight[:, -144:].normal_(0.0, 0.20)
        m_v5.eval_lt_fc1.weight[:, -144:].normal_(0.0, 0.20)
        for p in m_v5.parameters():
            p.mul_(1.2)
        py_se = m_v5.forward_state_eval(obs)
        py_lt = m_v5.forward_state_eval_lt(obs)

    wpath = tmp_path / "state_eval_v5_parity.safetensors"
    save_hybrid_weights(m_v5, wpath, levels=DEFAULT_LEVELS, k=4)
    for row, idx in enumerate(idxs):
        rs = nettai_gym.hybrid_rust_forward(str(wpath), batch, int(idx))
        assert rs["state_eval"] is not None
        assert rs["state_eval_lt"] is not None
        assert np.max(np.abs(py_se[row].numpy() - rs["state_eval"])) < 1e-4
        assert np.max(np.abs(py_lt[row].numpy() - rs["state_eval_lt"])) < 1e-4


@pytest.mark.parametrize("eval_hidden", [768, 1024])
def test_pytorch_rust_state_eval_wide_parity(tmp_path, eval_hidden):
    """Verify scaled StateEval v4 (768 and 1024 hidden width) PyTorch <-> Rust parity."""
    nettai_gym = pytest.importorskip("nettai_gym")
    torch.manual_seed(71 + eval_hidden)
    spec = parse_hybrid_spec(nettai_gym.hybrid_spec())
    m = HybridModel(spec, MODEL_SIZES["tiny"], use_state_eval_v4=True, eval_hidden=eval_hidden)
    with torch.no_grad():
        for mod in (m.eval_film_ctx, m.eval_film_hand, m.eval_film_form, m.eval_film_folder):
            mod.weight.normal_(0.0, 0.20)
            mod.bias.normal_(0.0, 0.08)
    m.eval()

    pool = nettai_gym.HybridPool(games=["exe6"], threads=2, max_fight_ticks=1200)
    batch = pool.collect(
        rounds=6,
        seat0={"kind": "heuristic", "level": "normal"},
        seat1={"kind": "bot", "name": "masher"},
        seed=233,
        delay=(8, 12),
        k=4,
        record_seats=(True, False),
        fight_sample_rate=0.5,
    )
    idxs = np.where(batch["phase"] == 1)[0][:6]
    assert len(idxs) >= 2
    obs = unpack_csr_batch(batch, idxs, spec, torch.device("cpu"))
    with torch.no_grad():
        py_se = m.forward_state_eval(obs)
        py_lt = m.forward_state_eval_lt(obs)

    wpath = tmp_path / f"state_eval_v4_w{eval_hidden}.safetensors"
    save_hybrid_weights(m, wpath, levels=DEFAULT_LEVELS, k=4)
    for row, idx in enumerate(idxs):
        rs = nettai_gym.hybrid_rust_forward(str(wpath), batch, int(idx))
        assert rs["state_eval"] is not None
        assert rs["state_eval_lt"] is not None
        assert np.max(np.abs(py_se[row].numpy() - rs["state_eval"])) < 1e-4
        assert np.max(np.abs(py_lt[row].numpy() - rs["state_eval_lt"])) < 1e-4


def test_duel_seeds_matches_separate_mirrored_deals():
    bridge = pytest.importorskip("nettai_gym")
    pool = bridge.HybridPool(["exe6", "exe5"], threads=3, max_fight_ticks=300)
    a = {"kind": "bot", "name": "duelist"}
    b = {"kind": "bot", "name": "masher"}
    seeds = [1137, 7331]
    separate = [pool.duel(2, a, b, seed, True) for seed in seeds]
    together = pool.duel_seeds(2, a, b, seeds, True)
    groups = pool.duel_groups(2, a, b, [(seeds, False), (seeds[:1], True)], True)
    assert groups == [together, pool.duel(2, b, a, seeds[0], True)]
    for i, row in enumerate(together):
        assert row["deals"] == 4
        for field in ("a_both", "b_both", "split", "a_wins", "b_wins", "draws", "truncated", "a_hp_dealt", "b_hp_dealt"):
            assert row[field] == pytest.approx(sum(suite[i][field] for suite in separate))
        assert row["truncated"] + row["a_wins"] + row["b_wins"] + row["draws"] == 8
        assert row["truncated"] > 0  # The deliberately short limit cannot count as a draw.
    with pytest.raises(RuntimeError, match="at least one seed"):
        pool.duel_seeds(2, a, b, [], True)


def test_completed_duels_report_hp_loss_after_navis_spawn():
    bridge = pytest.importorskip("nettai_gym")
    pool = bridge.HybridPool(["exe5"], threads=2)
    attacker = {"kind": "bot", "name": "duelist"}
    target = {"kind": "bot", "name": "still"}
    result, = pool.duel(1, attacker, target, 13375, True)
    assert result["truncated"] == 0
    assert result["a_hp_dealt"] > 0


def test_cached_gather_matches_sparse_with_splits_repeats_and_missing_tokens():
    from nettai_ai.observations import ObservationCache

    raw = _mock_raw_spec()
    spec = parse_hybrid_spec(raw)
    batch = _mock_csr_batch(raw, n=24)
    # An entire missing source should still have a well-defined shape.
    for key in ("x", "ids", "pos"):
        batch[key]["rules"] = batch[key]["rules"][:0]
    batch["offsets"]["rules"].fill(0)
    device = torch.device("cpu")
    cache = ObservationCache(batch, spec, device)
    for indices in (np.arange(24), np.array([4, 5, 4, 1]), np.array([1]), np.array([], dtype=np.int64)):
        expected = unpack_csr_batch(batch, indices, spec, device)
        torch.testing.assert_close(cache(indices), expected, atol=0, rtol=0)
