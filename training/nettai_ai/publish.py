"""Publish a trained network (hybrid or legacy) to github.com/nettaisen/nettai-ai.

    uv run python -m nettai_ai.publish runs/hybrid1/best.safetensors [--line 0.30] [--out FILE] [--release]
    uv run python -m nettai_ai.publish runs/hybrid1/checkpoints/ckpt_005.pt [--line 0.30] [--out FILE] [--release]
    uv run python -m nettai_ai.publish runs/NAME/checkpoints/ckpt_0002000.pt [--line 0.11] [--out FILE] [--release]

Auto-detects `nettai-hybrid-ai` (.safetensors or .pt checkpoint) vs legacy `nettai-ai` checkpoints,
strips provenance metadata down to PLAYED keys, runs the Rust verification tests with
NETTAI_AI_WEIGHTS pointing at the file, writes `--out`, and with `--release` publishes it as
`<line>-r<revision>` on github.com/nettaisen/nettai-ai.
"""

from __future__ import annotations

import argparse
import hashlib
import os
import re
import subprocess
import tempfile
from pathlib import Path

import torch
from safetensors import safe_open
from safetensors.torch import load_file, save_file

from .export import export
from .hybrid_model import (
    DEFAULT_LEVELS,
    HybridModel,
    HybridModelConfig,
    parse_hybrid_spec,
    save_hybrid_weights,
)

ROOT = Path(__file__).resolve().parents[2]  # the nettai repository
FILE = "nettai-ai.safetensors"
REPO = "nettaisen/nettai-ai"

# Metadata nettai reads to play a network (provenance stripped before publishing).
PLAYED = ("format", "format_version", "spec_hash", "architecture", "levels", "k", "screen_decisions")

LEGACY_CHECKS = [
    ["cargo", "test", "-p", "nettai-training", "--features", "legacy-live", "--lib", "ai::tests::weights_to_publish", "--", "--ignored"],
]

HYBRID_CHECKS = [
    ["cargo", "test", "-p", "nettai-training", "--features", "live", "--lib", "hybrid::net::tests::weights_to_publish", "--", "--ignored"],
    ["cargo", "test", "-p", "nettai", "--lib", "the_dummy_that_fights_takes_hp_away", "--", "--ignored"],
]


def ai_line() -> str:
    """nettai-training's major and minor version, from crates/nettai-training/Cargo.toml."""
    manifest = ROOT / "crates" / "nettai-training" / "Cargo.toml"
    text = manifest.read_text()
    m = re.search(r'^\[package\][^\[]*?^version\s*=\s*"(\d+)\.(\d+)\.', text, re.M | re.S)
    if not m:
        raise SystemExit(f"publish: no [package] version in {manifest}")
    return f"{m[1]}.{m[2]}"


def check(weights: Path, hybrid: bool) -> None:
    cmds = HYBRID_CHECKS if hybrid else LEGACY_CHECKS
    for cmd in cmds:
        print("check:", " ".join(cmd))
        r = subprocess.run(cmd, cwd=ROOT, env={**os.environ, "NETTAI_AI_WEIGHTS": str(weights)})
        if r.returncode != 0:
            raise SystemExit(f"publish: the check failed: {' '.join(cmd)}")


def next_revision(line: str) -> int:
    """The line's next release revision: one past its releases' highest (`<line>-r<N>`)."""
    out = subprocess.run(
        ["gh", "release", "list", "-R", REPO, "--limit", "1000", "--json", "tagName", "--jq", ".[].tagName"],
        capture_output=True,
        text=True,
        check=True,
    ).stdout
    revisions = [int(m[1]) for tag in out.split() if (m := re.fullmatch(rf"{re.escape(line)}-r(\d+)", tag))]
    return max(revisions, default=0) + 1


def prepare_weights(src: Path, exported: Path) -> bool:
    """Export `src` (.safetensors or .pt checkpoint) to `exported`. Returns True if hybrid."""
    if src.suffix == ".safetensors":
        with safe_open(str(src), "pt") as f:
            meta = f.metadata()
        is_hybrid = meta.get("format") == "nettai-hybrid-ai"
        save_file(load_file(str(src)), str(exported), metadata={k: meta[k] for k in PLAYED})
        return is_hybrid

    ckpt_path = src
    if src.is_dir():
        best = src / "best.safetensors"
        if best.exists():
            return prepare_weights(best, exported)
        pts = sorted((src / "checkpoints").glob("ckpt_*.pt"))
        if not pts:
            raise SystemExit(f"publish: no checkpoints found in {src}")
        ckpt_path = pts[-1]

    state = torch.load(ckpt_path, map_location="cpu", weights_only=False)
    if state.get("format") == "nettai-hybrid-ai":
        spec = parse_hybrid_spec(state["spec"])
        mcfg_raw = dict(state["model_cfg"])
        mcfg_raw["pool_only"] = tuple(mcfg_raw["pool_only"])
        model = HybridModel(spec, HybridModelConfig(**mcfg_raw))
        model.load_state_dict(state["model"])
        save_hybrid_weights(
            model,
            exported,
            levels=state.get("levels", DEFAULT_LEVELS),
            k=int(state.get("k", 4)),
            screen_decisions=int(state.get("screen_decisions", 24)),
        )
        return True

    # Legacy PPO checkpoint
    with tempfile.TemporaryDirectory() as tmp:
        raw = Path(tmp) / "exported.safetensors"
        export(str(ckpt_path), raw, Path(tmp) / "fixture.safetensors")
        with safe_open(str(raw), "pt") as f:
            meta = f.metadata()
        save_file(load_file(str(raw)), str(exported), metadata={k: meta[k] for k in PLAYED})
    return False


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("checkpoint", help="a .safetensors file, a .pt checkpoint, or a run directory")
    ap.add_argument("--line", default=None, help="the nettai-training minor version it is for (default: crates/nettai-training/Cargo.toml's)")
    ap.add_argument("--out", default=FILE, help=f"where the checked file is written (default: {FILE})")
    ap.add_argument("--skip-check", action="store_true", help="skip cargo verification tests")
    ap.add_argument("--release", action="store_true", help="publish it as the line's next release of the repository")
    a = ap.parse_args()
    line = a.line or ai_line()
    if not re.fullmatch(r"\d+\.\d+", line):
        raise SystemExit(f"publish: --line {line!r} isn't a major.minor version")
    src = Path(a.checkpoint).resolve()
    with tempfile.TemporaryDirectory() as tmp:
        out = Path(tmp) / FILE
        is_hybrid = prepare_weights(src, out)
        if not a.skip_check:
            check(out, is_hybrid)
        data = out.read_bytes()
    out = Path(a.out).resolve()
    out.write_bytes(data)
    sha = hashlib.sha256(data).hexdigest()
    kind = "hybrid" if is_hybrid else "legacy"
    print(f"publish ({kind}): {out} ({len(data):,} bytes), SHA-256 {sha}")
    if not a.release:
        print("publish: not released (--release publishes it)")
        return
    tag = f"{line}-r{next_revision(line)}"
    with tempfile.TemporaryDirectory() as tmp:
        asset = Path(tmp) / FILE
        asset.write_bytes(data)
        notes = f"The hybrid neural network nettai {line}'s practice dummy plays.\n\nSHA-256 {sha}"
        subprocess.run(
            ["gh", "release", "create", tag, str(asset), "-R", REPO, "--target", "main", "--title", f"{line} {tag.split('-')[1]}", "--notes", notes],
            check=True,
        )
    print(f"publish: released {tag}; the repository's Pages workflow puts it on the site")


if __name__ == "__main__":
    torch.set_grad_enabled(False)
    main()
