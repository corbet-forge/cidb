#!/usr/bin/env bash
CRST_ROOT=${CRST_ROOT:-$(cd "$(dirname "$(readlink -f "$0")")" && pwd)}; CRST_SCRATCH=${CRST_SCRATCH:-$HOME/.local/state/crst}; export CRST_ROOT CRST_SCRATCH
# cmty-lock-refresh.sh: the nightly `xtask lock-refresh` (D3; cmeet tools/xtask/src/ws/integ/refresh.rs).
# Moves every owned git pin of every committed Cargo.lock of the 68 cmtymeet repos to newest main in ONE round, verifies
# (cargo metadata --locked, cargo check --locked, load guard) and pushes all changed repos as one push.
# Runs the xtask of the integration root ($CRST_SCRATCH/ws/cmeet, synced to main). The clone set, logs and the
# one-time payload pointer live in $CRST_SCRATCH/lockrefresh:
#   WITH   optional: one line, the payload directory for `--with` (the 410 batch). Removed after a green run (exit 0),
#          because the payload rides on exactly one refresh (a rerun with it would skip every patch as already on main).
#   logs/  one log per run.
set -uo pipefail
. "$CRST_ROOT/build-env.sh" || exit 1
dir="$CRST_SCRATCH/lockrefresh"
mkdir -p "$dir/logs" "$dir/tmp"
export TMPDIR="$dir/tmp"
log="$dir/logs/lock-refresh-$(date +%Y%m%d-%H%M%S).log"
args=(lock-refresh --dir "$dir")
with=""
if [ -s "$dir/WITH" ]; then with=$(head -1 "$dir/WITH"); args+=(--with "$with"); fi
cd "$CRST_SCRATCH/ws/cmeet" || exit 1
cargo xtask "${args[@]}" "$@" >"$log" 2>&1
status=$?
if [ "$status" -eq 0 ] && [ -n "$with" ] && ! printf '%s\n' "$@" | grep -qx -- --dry; then
    mv "$dir/WITH" "$dir/WITH.done-$(date +%Y%m%d)"
fi
grep -E '^lock-refresh: (rounds|pushed|nothing|plan:|gave up)|PARTIAL|RED|WARNING|^xtask:' "$log" | tail -40
echo "cmty-lock-refresh: exit $status; log $log"
exit "$status"
