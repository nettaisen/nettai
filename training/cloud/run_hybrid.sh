#!/usr/bin/env bash
# Launch a neural network Expert Iteration training run in tmux on the cloud machine,
# auto-detecting Vast.ai container CPU quota (cgroup v2) unless `--set threads=...`
# is explicitly passed, with TensorBoard on localhost:6006.
#
#   training/cloud/run_hybrid.sh NAME [hybrid_train.py arguments...]
#
# Example:
#   training/cloud/run_hybrid.sh hybrid1 --config configs/hybrid_cloud.toml
#   training/cloud/run_hybrid.sh hybrid1 --config configs/hybrid_cloud.toml --resume
set -euo pipefail

if [ $# -lt 1 ]; then
    echo "usage: $0 NAME [hybrid_train.py arguments...]" >&2
    exit 2
fi
name="$1"
shift
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
training="$(dirname "$here")"
export PATH="$HOME/.local/bin:$HOME/.cargo/bin:$PATH"

# Auto-detect container CPU quota on Vast.ai so we don't oversubscribe cores.
has_threads=0
for a in "$@"; do
    if [[ "$a" == threads=* ]]; then
        has_threads=1
    fi
done
extra_args=()
if [ "$has_threads" -eq 0 ]; then
    cores="$(nproc 2>/dev/null || echo 8)"
    if [ -r /sys/fs/cgroup/cpu.max ]; then
        read -r q period < /sys/fs/cgroup/cpu.max || true
        if [ "${q:-max}" != "max" ] && [ "${period:-0}" -gt 0 ] 2>/dev/null; then
            quota=$(( q / period ))
            if [ "$quota" -gt 0 ] && [ "$quota" -lt "$cores" ]; then
                cores="$quota"
            fi
        fi
    fi
    # Leave ~2 cores for PyTorch / OS overhead when we have plenty of cores.
    if [ "$cores" -gt 6 ]; then
        worker_threads=$(( cores - 2 ))
    else
        worker_threads="$cores"
    fi
    extra_args+=(--set "threads=$worker_threads")
fi

run="runs/$name"
mkdir -p "$training/$run"
args=$(printf ' %q' "$@" "${extra_args[@]}")
session="hybrid-$name"
if tmux has-session -t "$session" 2>/dev/null; then
    echo "run_hybrid: tmux session $session is already running" >&2
    exit 1
fi
tmux new-session -d -s "$session" -c "$training" \
    "uv run --no-sync python -m nettai_ai.hybrid_train --run-dir $run$args 2>&1 | tee -a $run/train.log"
if ! tmux has-session -t tensorboard 2>/dev/null; then
    tmux new-session -d -s tensorboard -c "$training" \
        "uv run --no-sync tensorboard --logdir runs --host 127.0.0.1 --port 6006"
fi
echo "run_hybrid: started tmux session '$session' (extra:${extra_args[*]:- none})"
echo "  log:         training/$run/train.log"
echo "  attach:      tmux attach -t $session"
echo "  TensorBoard: http://localhost:6006 (via ssh -L 6006:localhost:6006 ...)"
