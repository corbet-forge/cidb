#!/usr/bin/env bash
# lane-cleanup.sh removes a lane's target directory only when git says every checkout is contained in origin/main.
set -euo pipefail
here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
t=$(mktemp -d); trap 'rm -rf -- "$t"' EXIT
export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_SYSTEM=/dev/null GIT_AUTHOR_NAME=t GIT_AUTHOR_EMAIL=t@invalid GIT_COMMITTER_NAME=t GIT_COMMITTER_EMAIL=t@invalid
export CRST_SCRATCH=$t/s LANE_IDLE_HOURS=0
unset LANE_SCRATCH   # it would name the lanes instead
fail() { echo "FAIL: $*"; exit 1; }
mkdir -p "$t/bin" "$t/s/a/repo" "$t/s/a/target"
printf '#!/bin/sh\nexit 0\n' > "$t/bin/systemctl"; chmod 755 "$t/bin/systemctl"
PATH=$t/bin:$PATH
: > "$t/s/a/.cmeet-lane"; : > "$t/s/a/target/.rustc_info.json"
git init -q "$t/s/a/repo"; git -C "$t/s/a/repo" commit -q --allow-empty -m base
git -C "$t/s/a/repo" update-ref refs/remotes/origin/main HEAD
out=$(bash "$here/lane-cleanup.sh")
grep -q "would remove $t/s/a/target" <<< "$out" || fail "a merged lane was not offered: $out"
# a git that fails on the comparison
printf '#!/bin/sh\ncase "$*" in *rev-list*) exit 128 ;; esac\nexec "%s" "$@"\n' "$(command -v git)" > "$t/bin/git"; chmod 755 "$t/bin/git"
out=$(bash "$here/lane-cleanup.sh" --apply)
[ -d "$t/s/a/target" ] || fail "removed although git could not compare: $out"
# a find that cannot list the checkouts
rm "$t/bin/git"
printf '#!/bin/sh\ncase "$*" in *"-name .git "*) exit 1 ;; esac\nexec "%s" "$@"\n' "$(command -v find)" > "$t/bin/find"; chmod 755 "$t/bin/find"
out=$(bash "$here/lane-cleanup.sh" --apply)
[ -d "$t/s/a/target" ] || fail "removed although the checkouts could not be listed: $out"
echo "lane-cleanup.test: ok"
