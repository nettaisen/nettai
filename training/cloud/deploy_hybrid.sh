#!/usr/bin/env bash
# One-command deploy from your local machine to a fresh Vast.ai instance:
#   1. Rsyncs this repo + content/ submodules (no ROMs, no target/, no .venv/, no git credentials needed)
#   2. Runs training/cloud/setup_hybrid.sh remotely (builds nettai_gym + checks CUDA & parity)
#   3. Optionally launches training/cloud/run_hybrid.sh in tmux!
#
# Usage:
#   training/cloud/deploy_hybrid.sh -p PORT root@HOST [--remote /workspace/nettai] [--run NAME] [--size default|large] [--skip-setup]
#
# Example:
#   training/cloud/deploy_hybrid.sh -p 41234 root@ssh5.vast.ai --run hybrid1
set -euo pipefail

port=""
remote="/workspace/nettai"
run_name=""
size=""
skip_setup=0
host=""

while [ $# -gt 0 ]; do
    case "$1" in
        -p|--port) port="$2"; shift 2 ;;
        --remote) remote="$2"; shift 2 ;;
        --run) run_name="$2"; shift 2 ;;
        --size) size="$2"; shift 2 ;;
        --skip-setup) skip_setup=1; shift ;;
        -h|--help)
            sed -n '2,12p' "$0"
            exit 0
            ;;
        -*)
            echo "unknown option: $1" >&2; exit 2 ;;
        *)
            if [ -z "$host" ]; then host="$1"; shift; else echo "unexpected arg: $1" >&2; exit 2; fi ;;
    esac
done

if [ -z "$host" ]; then
    echo "usage: $0 [-p PORT] root@HOST [--remote /workspace/nettai] [--run NAME] [--size default|large] [--skip-setup]" >&2
    exit 2
fi

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
root="$(cd "$here/../.." && pwd)"
ssh_opts=(-o StrictHostKeyChecking=accept-new)
if [ -f "$HOME/.ssh/nettai_vast" ]; then
    ssh_opts+=(-i "$HOME/.ssh/nettai_vast" -o IdentitiesOnly=yes)
fi
if [ -n "$port" ]; then
    ssh_opts+=(-p "$port")
fi
ssh_str="ssh ${ssh_opts[*]}"

echo "== syncing repo + content/ to $host:$remote"
ssh "${ssh_opts[@]}" "$host" "mkdir -p '$remote'"
rsync -az --delete -e "$ssh_str" \
    --exclude '/target' \
    --exclude '/training/bridge/target' \
    --exclude '/training/.venv' \
    --exclude '/training/runs' \
    --exclude '/training/.pytest_cache' \
    --exclude '/signaling/node_modules' \
    --exclude '/.git' \
    --exclude '.DS_Store' \
    --exclude '__pycache__' \
    "$root/" "$host:$remote/"

if [ "$skip_setup" -eq 0 ]; then
    echo "== running setup_hybrid.sh on $host"
    ssh "${ssh_opts[@]}" "$host" "cd '$remote' && bash training/cloud/setup_hybrid.sh"
fi

if [ -n "$run_name" ]; then
    size_arg=""
    if [ -n "$size" ]; then
        size_arg="--size $size"
    fi
    echo "== launching training run '$run_name' on $host"
    ssh "${ssh_opts[@]}" "$host" "cd '$remote' && bash training/cloud/run_hybrid.sh '$run_name' --config configs/hybrid_cloud.toml $size_arg"
fi

echo ""
echo "== next commands (from your Mac):"
echo "  Watch training:   ssh ${port:+-p $port }$host -t 'tmux attach -t hybrid-${run_name:-NAME}'"
echo "  TensorBoard:      ssh ${port:+-p $port }-L 6006:localhost:6006 $host"
echo "  Sync weights:     training/cloud/sync.sh ${port:+-p $port }$host $remote ${run_name:-NAME}"
