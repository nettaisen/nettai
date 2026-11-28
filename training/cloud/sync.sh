#!/usr/bin/env bash
# Copies runs back from a cloud / Vast.ai machine: weights, checkpoints, TensorBoard logs, train.log.
# Run it on your local machine:
#
#   training/cloud/sync.sh [-p PORT] HOST [REMOTE_REPO] [RUN]
#
# Examples:
#   training/cloud/sync.sh -p 41234 root@ssh5.vast.ai /workspace/nettai hybrid1
#   training/cloud/sync.sh mybox nettai first
set -euo pipefail

port=""
while getopts ":p:" opt; do
    case "$opt" in
        p) port="$OPTARG" ;;
        *) echo "usage: $0 [-p PORT] HOST [REMOTE_REPO] [RUN]" >&2; exit 2 ;;
    esac
done
shift $((OPTIND - 1))

if [ $# -lt 1 ]; then
    echo "usage: $0 [-p PORT] HOST [REMOTE_REPO] [RUN]" >&2
    exit 2
fi
host="$1"
remote="${2:-/workspace/nettai}"
run="${3:-}"
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
training="$(dirname "$here")"

src="$remote/training/runs/${run:+$run/}"
dst="$training/runs/${run:+$run/}"
mkdir -p "$dst"
ssh_cmd="ssh -o StrictHostKeyChecking=accept-new${port:+ -p $port}"
if [ -f "$HOME/.ssh/nettai_vast" ]; then
    ssh_cmd="$ssh_cmd -i $HOME/.ssh/nettai_vast -o IdentitiesOnly=yes"
fi
rsync -az --info=progress2 -e "$ssh_cmd" "$host:$src" "$dst"
echo "sync: $host:$src -> $dst"
