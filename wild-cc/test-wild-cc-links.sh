#!/usr/bin/env bash
# The real-link test (test-wild-cc.sh) as a CI case. It takes the driver from this directory and the linkers from PATH.
# Every program the test needs must be there: a missing one fails the case and is named, and so does a test step that
# reports it was skipped. `wild` must be the unwrapped linker (a wrapper may write its own RUNPATH).
set -euo pipefail

SCRIPT_DIR=$(cd "$(dirname "$0")" && pwd)

# `ccid check` puts its compiler-cache wrappers in front of the job's C compiler; they write their own lines to stderr,
# and step 1 of the test asserts that a Wild link writes none. The test links with the compiler behind them.
PATH=$(printf '%s' "$PATH" | tr : '\n' | grep -v '/ccid-compiler-' | paste -sd:)

missing=()
for tool in rustc cc readelf wild mold ld.lld strace; do
  command -v "$tool" >/dev/null 2>&1 || missing+=("$tool")
done
if [ "${#missing[@]}" -gt 0 ]; then
  echo "FAIL: wild-cc real links cannot run, missing from PATH: ${missing[*]}" >&2
  exit 1
fi

TMP=$(mktemp -d)
trap 'rm -rf "${TMP:?}"' EXIT

mkdir "$TMP/wild" "$TMP/mold" "$TMP/gccld"
ln -s "$(command -v wild)" "$TMP/wild/ld"
ln -s "$(command -v mold)" "$TMP/mold/ld.mold"
ln -s "$(command -v ld.lld)" "$TMP/gccld/ld.lld"
sed -e "s|@WILD_DIR@|$TMP/wild|" -e "s|@MOLD_DIR@|$TMP/mold|" "$SCRIPT_DIR/wild-cc" >"$TMP/wild-cc"
chmod +x "$TMP/wild-cc"

unset CMTY_WILD WILD_CC_FORCE_MOLD WILD_CC_THREADS WILD_CC_CC CC
rc=0
WILD_CC="$TMP/wild-cc" WILD_CC_GCCLD="$TMP/gccld" bash "$SCRIPT_DIR/test-wild-cc.sh" >"$TMP/out" 2>&1 || rc=$?
cat "$TMP/out"
[ "$rc" -eq 0 ] || exit "$rc"
if grep -q '^SKIP' "$TMP/out"; then
  echo "FAIL: a real-link step was skipped" >&2
  exit 1
fi
