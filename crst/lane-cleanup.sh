#!/usr/bin/env bash
CRST_ROOT=${CRST_ROOT:-$(cd "$(dirname "$(readlink -f "$0")")" && pwd)}; CRST_SCRATCH=${CRST_SCRATCH:-$HOME/.local/state/crst}; export CRST_ROOT CRST_SCRATCH
# Remove the cargo target* directories of idle, fully merged cmtymeet lanes.
# usage: lane-cleanup.sh [--apply]   (default: dry run, lists what would be freed)
# A lane is $CRST_SCRATCH/<lane> with a .cmeet-lane marker under it. Its target dirs go only when no file in the lane
# (outside target dirs) changed for LANE_IDLE_HOURS (24) AND every repo checkout of the lane is on a branch (or detached HEAD)
# already contained in origin/main. Worktrees, STATE and logs stay. ws, jbot, sccache, docs, audit, fuzz are never touched.
set -uo pipefail
S=${LANE_SCRATCH:-$CRST_SCRATCH}
HOURS=${LANE_IDLE_HOURS:-24}
MIN=$((HOURS*60))
APPLY=0; [ "${1:-}" = --apply ] && APPLY=1
total=0
for lane in "$S"/*/; do
    n=$(basename "$lane")
    case $n in ws|jbot|sccache|docs|audit|fuzz) continue ;; esac
    [ -n "$(find "$lane" -maxdepth 4 -name .cmeet-lane -print -quit 2>/dev/null)" ] || continue
    # The lane's target dirs: below the lane today; in the prepared caches layout (cmty-build/cache_layout.py) below its
    # /caches/cargo/targets directory as well.
    tdirs=("$lane"); ld=$(python3 "${CMTY_CACHE_LAYOUT_PY:-$CRST_ROOT/cache_layout.py}" lane-dir "$n" 2>/dev/null)
    [ -n "$ld" ] && [ "$ld" != "${lane%/}" ] && [ -d "$ld" ] && tdirs+=("$ld")
    mapfile -t tg < <(find "${tdirs[@]}" -maxdepth 3 -type d -name 'target*' \( -exec test -e '{}/CACHEDIR.TAG' -o -e '{}/.rustc_info.json' \; \) -print -prune 2>/dev/null)
    [ ${#tg[@]} -gt 0 ] || continue
    # activity: any file outside target dirs, or the top of a target dir, newer than DAYS
    prune=(); for t in "${tg[@]}"; do prune+=(-path "$t" -o); done
    if [ -n "$(find "$lane" \( "${prune[@]}" -false \) -prune -o -type f -mmin -"$MIN" -print -quit 2>/dev/null)" ]; then echo "skip $n: changed within ${HOURS}h"; continue; fi
    if [ -n "$(for t in "${tg[@]}"; do find "$t" -maxdepth 2 -mmin -"$MIN" -print -quit 2>/dev/null; done)" ]; then echo "skip $n: target active within ${HOURS}h"; continue; fi
    if systemctl --user list-units --state=active --no-legend "cmty-run-$n*" "cmty-land-$n*" 2>/dev/null | grep -q .; then echo "skip $n: run/land unit active"; continue; fi
    ok=1
    # a find that fails is not "no checkouts"
    checkouts=$(find "$lane" -maxdepth 3 -name .git -not -path '*/target*' 2>/dev/null) || { echo "skip $n: its checkouts cannot be listed"; continue; }
    while IFS= read -r g; do
        [ -n "$g" ] || continue
        r=$(dirname "$g")
        git -C "$r" rev-parse -q --verify origin/main >/dev/null 2>&1 || { echo "skip $n: $(basename "$r") has no origin/main"; ok=0; break; }
        # HEAD (the checked-out branch or detached commit) must be contained in origin/main
        # a git that cannot say is not "contained"
        ahead=$(git -C "$r" rev-list -1 HEAD ^origin/main 2>/dev/null) || { echo "skip $n: $(basename "$r") cannot be compared with origin/main"; ok=0; break; }
        if [ -n "$ahead" ]; then
            echo "skip $n: $(basename "$r") has unmerged work"; ok=0; break
        fi
    done <<< "$checkouts"
    [ $ok = 1 ] || continue
    for t in "${tg[@]}"; do
        b=$(du -sb "$t" 2>/dev/null | cut -f1); total=$((total + ${b:-0}))
        if [ $APPLY = 1 ]; then rm -rf -- "$t" && echo "removed $t ($b bytes)"; else echo "would remove $t ($b bytes)"; fi
    done
done
echo "$([ $APPLY = 1 ] && echo freed || echo would free) $total bytes"
