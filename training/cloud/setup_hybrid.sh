#!/usr/bin/env bash
# Sets up a fresh Vast.ai (or Ubuntu) cloud machine for neural network training:
# build tools, Rust, uv, Python deps, the release `nettai_gym` bridge, CUDA check,
# cgroup CPU quota check, and the PyTorch<->Rust parity test.
#
# Works as root (Vast.ai containers without sudo) or non-root with sudo.
#   training/cloud/setup_hybrid.sh
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
training="$(dirname "$here")"

SUDO=""
if [ "$(id -u)" -ne 0 ] && command -v sudo >/dev/null 2>&1; then
    SUDO="sudo"
fi

echo "== system packages"
$SUDO apt-get update -q
$SUDO env DEBIAN_FRONTEND=noninteractive apt-get install -yq \
    build-essential pkg-config git tmux rsync curl ca-certificates

echo "== Rust"
if ! command -v cargo >/dev/null 2>&1 && [ ! -x "$HOME/.cargo/bin/cargo" ]; then
    curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal
fi
if [ -f "$HOME/.cargo/env" ]; then
    # shellcheck disable=SC1091
    source "$HOME/.cargo/env"
fi
export PATH="$HOME/.cargo/bin:$PATH"
rustc --version

echo "== uv"
if ! command -v uv >/dev/null 2>&1 && [ ! -x "$HOME/.local/bin/uv" ]; then
    curl -LsSf https://astral.sh/uv/install.sh | sh
fi
export PATH="$HOME/.local/bin:$PATH"

echo "== Python environment"
cd "$training"
uv sync

echo "== building nettai_gym (release)"
# This bridge stays on the training host. Preserve explicit flags, including
# an empty RUSTFLAGS when someone needs a portable build.
export RUSTFLAGS="${RUSTFLAGS--C target-cpu=native}"
uv run maturin develop --release --uv --manifest-path bridge/Cargo.toml

echo "== hardware & parity check"
uv run --no-sync python - <<'EOF'
import os, pathlib, torch, nettai_gym

print("torch:", torch.__version__, "cuda_available:", torch.cuda.is_available())
if torch.cuda.is_available():
    props = torch.cuda.get_device_properties(0)
    print(f"GPU: {props.name} ({props.total_memory / (1024**3):.1f} GiB)")

quota = None
p = pathlib.Path("/sys/fs/cgroup/cpu.max")
if p.exists():
    parts = p.read_text().strip().split()
    if len(parts) == 2 and parts[0] != "max":
        quota = max(1, int(parts[0]) // int(parts[1]))
print("nproc:", os.cpu_count(), "cgroup_quota:", quota)

spec = nettai_gym.hybrid_spec()
print("hybrid_spec hash:", spec["hash"], "sets:", ", ".join(spec["sets"]))
EOF

uv run --no-sync pytest -v tests/test_hybrid_model.py
echo "setup_hybrid: ready! Start training with:"
echo "  training/cloud/run_hybrid.sh hybrid1 --config configs/hybrid_cloud.toml"
