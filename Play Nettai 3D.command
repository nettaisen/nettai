#!/bin/sh
# Run the native game from this checkout with its own local profile.
set -eu
cd "$(dirname "$0")"
export NETTAI_DATA="$PWD/data/3d"
export NETTAI_CONTENT="$PWD/content"
unset NETTAI_SETTINGS NETTAI_BUILDS NETTAI_REPLAYS NETTAI_RULESETS NETTAI_LOG
# Use perspective on first launch, then keep the camera chosen in Settings.
if [ ! -f "$NETTAI_DATA/settings.toml" ]; then
    export NETTAI_PROJECTION="${NETTAI_PROJECTION:-perspective}"
fi
case "${1:-exe6}" in
    exe4|exe5|exe6)
        export NETTAI_PRACTICE="${1:-exe6}"
        export NETTAI_PRACTICE_OPPONENT=random
        ;;
    menu) unset NETTAI_PRACTICE ;;
    *) echo "Usage: $0 [exe4|exe5|exe6|menu]" >&2; exit 2 ;;
esac
if [ -z "${NETTAI_ROMS:-}" ] && [ -d "$HOME/Documents/Tango/roms" ]; then
    export NETTAI_ROMS="$HOME/Documents/Tango/roms"
fi
if [ ! -x target/debug/nettai ]; then
    export PATH="$HOME/.cargo/bin:$PATH"
    cargo build --locked --target-dir target -p nettai
fi
printf '%s\n' 'Select chips with Z. Press Enter, then Z to fight.' \
    'Move with arrows. Z uses a chip, X fires, Esc opens the practice menu.'
exec ./target/debug/nettai
