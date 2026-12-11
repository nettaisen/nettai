"""Publish a trained Hybrid AI network (`nettai-hybrid-ai`) to github.com/nettaisen/nettai-ai.

    uv run python -m nettai_ai.publish runs/hybrid1/best.safetensors [--line 0.33] [--out FILE] [--release]
    uv run python -m nettai_ai.publish runs/hybrid1/checkpoints/ckpt_005.pt [--line 0.33] [--out FILE] [--release]

Strips provenance metadata down to PLAYED keys, runs the Rust verification tests with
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

CHECKS = [
    ["cargo", "test", "-p", "nettai-training", "--features", "live", "--lib", "net::tests::weights_to_publish", "--", "--ignored"],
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


def check(weights: Path) -> None:
    for cmd in CHECKS:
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


def prepare_weights(src: Path, exported: Path) -> None:
    """Export `src` (.safetensors or .pt checkpoint) to `exported`."""
    if src.suffix == ".safetensors":
        with safe_open(str(src), "pt") as f:
            meta = f.metadata()
        if meta.get("format") != "nettai-hybrid-ai":
            raise SystemExit(f"publish: expected nettai-hybrid-ai format, got {meta.get('format')!r}")
        save_file(load_file(str(src)), str(exported), metadata={k: meta[k] for k in PLAYED})
        return

    ckpt_path = src
    if src.is_dir():
        best = src / "best.safetensors"
        if best.exists():
            prepare_weights(best, exported)
            return
        pts = sorted((src / "checkpoints").glob("ckpt_*.pt"))
        if not pts:
            raise SystemExit(f"publish: no checkpoints found in {src}")
        ckpt_path = pts[-1]

    state = torch.load(ckpt_path, map_location="cpu", weights_only=False)
    if state.get("format") != "nettai-hybrid-ai":
        raise SystemExit(f"publish: expected nettai-hybrid-ai checkpoint, got {state.get('format')!r}")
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


def main() -> None:
    p = argparse.ArgumentParser(description="Verify and publish a trained Hybrid AI weights file to github.com/nettaisen/nettai-ai.")
    p.add_argument("source", type=Path, help="checkpoint (.pt), run directory, or exported .safetensors")
    p.add_argument("--line", help="nettai-training major.minor line (default: read from Cargo.toml)")
    p.add_argument("--out", type=Path, help="copy the verified weights file to this path")
    p.add_argument("--release", action="store_true", help=f"create the next <line>-r<N> release on {REPO}")
    p.add_argument("--notes", default="", help="release notes (with --release)")
    args = p.parse_args()

    line = args.line or ai_line()
    with tempfile.TemporaryDirectory() as tmp:
        exported = Path(tmp) / FILE
        prepare_weights(args.source, exported)
        digest = hashlib.sha256(exported.read_bytes()).hexdigest()
        size = exported.stat().st_size
        print(f"prepared {exported.name}: {size:,} bytes, sha256={digest}")
        check(exported)
        if args.out is not None:
            args.out.parent.mkdir(parents=True, exist_ok=True)
            args.out.write_bytes(exported.read_bytes())
            print("wrote:", args.out)
        if args.release:
            rev = next_revision(line)
            tag = f"{line}-r{rev}"
            cmd = ["gh", "release", "create", tag, str(exported), "-R", REPO, "--title", tag]
            if args.notes:
                cmd += ["--notes", args.notes]
            else:
                cmd += ["--notes", f"Hybrid AI weights for nettai-training {line} ({size:,} bytes, sha256 `{digest}`)."]
            print("release:", " ".join(cmd))
            subprocess.run(cmd, cwd=ROOT, check=True)


if __name__ == "__main__":
    main()
