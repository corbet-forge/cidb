#!/usr/bin/env bash
# Offline deterministic stub test suite for wild-cc.
# Runs on any Linux host with bash and standard coreutils, without wild, mold, or rustc installed.
set -euo pipefail

SCRIPT_DIR=$(cd "$(dirname "$0")" && pwd)

TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT

mkdir -p "$TMP/wild" "$TMP/mold"

cat >"$TMP/wild/ld" <<'EOF'
#!/usr/bin/env bash
echo "Wild stub 0.0.0"
EOF
chmod +x "$TMP/wild/ld"

cat >"$TMP/mold/ld.mold" <<'EOF'
#!/usr/bin/env bash
echo "mold stub 0.0.0"
EOF
chmod +x "$TMP/mold/ld.mold"

cat >"$TMP/cc" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail

if [ -n "${STUB_CALLS:-}" ]; then
  printf 'CALL:' >>"$STUB_CALLS"
  for a in "$@"; do
    printf ' [%s]' "$a" >>"$STUB_CALLS"
  done
  printf '\n' >>"$STUB_CALLS"
fi

if [ -n "${STUB_RSP_CAPTURE:-}" ]; then
  for a in "$@"; do
    case "$a" in
      @?*)
        cp "${a#@}" "$STUB_RSP_CAPTURE"
        ;;
    esac
  done
fi

case "${1:-}" in
  --version)
    echo "stub-cc (test) 1.0.0"
    exit 0
    ;;
esac

for a in "$@"; do
  case "$a" in
    -print-file-name=*)
      printf '/stub/lib/%s\n' "${a#-print-file-name=}"
      exit 0
      ;;
  esac
done

stage="orig"
for a in "$@"; do
  if [ "$a" = "-B${WILD_CC_WILD_DIR:-}" ]; then
    stage="wild"
  elif [ "$a" = "-B${WILD_CC_MOLD_DIR:-}" ]; then
    stage="mold"
  fi
done

case "$stage" in
  wild)
    if [ "${STUB_FAIL_WILD:-0}" = "1" ]; then
      echo "stub-wild: unsupported option" >&2
      exit 1
    fi
    ;;
  mold)
    if [ "${STUB_FAIL_MOLD:-0}" = "1" ]; then
      echo "stub-mold: unsupported option" >&2
      exit 1
    fi
    ;;
  orig)
    if [ "${STUB_FAIL_LLD:-0}" = "1" ]; then
      echo "stub-lld: link failed" >&2
      exit 1
    fi
    ;;
esac
exit 0
EOF
chmod +x "$TMP/cc"

# The driver as a package installs it: the two placeholders replaced by the linker directories, in a new file.
DRIVER="$TMP/wild-cc"
sed -e "s|@WILD_DIR@|$TMP/wild|" -e "s|@MOLD_DIR@|$TMP/mold|" "$SCRIPT_DIR/wild-cc" >"$DRIVER"
chmod +x "$DRIVER"

unset CMTY_WILD WILD_CC_FORCE_MOLD WILD_CC_THREADS CC
export WILD_CC_WILD_DIR="$TMP/wild"
export WILD_CC_MOLD_DIR="$TMP/mold"
export WILD_CC_CC="$TMP/cc"
export WILD_CC_LOG="$TMP/links.tsv"
export TMPDIR="$TMP"

fail() {
  echo "FAIL: $*" >&2
  exit 1
}

assert_eq() {
  local label=$1 got=$2 want=$3
  if [ "$got" != "$want" ]; then
    fail "$label: got '$got', want '$want'"
  fi
}

reset_case() {
  rm -f "$WILD_CC_LOG" "$TMP/calls.log" "$TMP/stderr.log" "$TMP/rsp.captured"
}

# 1. --version and -print-file-name=crt1.o pass directly to WILD_CC_CC
reset_case
out=$("$DRIVER" --version)
assert_eq "1a --version" "$out" "stub-cc (test) 1.0.0"
out=$("$DRIVER" -print-file-name=crt1.o)
assert_eq "1b -print-file-name" "$out" "/stub/lib/crt1.o"
[ ! -e "$WILD_CC_LOG" ] || fail "1c: queries should not write TSV log"

# 2. -print-prog-name=ld.lld returns wild ld by default, mold when forced
reset_case
out=$("$DRIVER" -B/sysroot/gcc-ld -print-prog-name=ld.lld)
assert_eq "2a default ld.lld" "$out" "$WILD_CC_WILD_DIR/ld"
out=$(WILD_CC_FORCE_MOLD=1 "$DRIVER" -B/sysroot/gcc-ld -print-prog-name=ld.lld)
assert_eq "2b WILD_CC_FORCE_MOLD=1 ld.lld" "$out" "$WILD_CC_MOLD_DIR/ld.mold"
out=$(CMTY_WILD=0 "$DRIVER" -B/sysroot/gcc-ld -print-prog-name=ld.lld)
assert_eq "2c CMTY_WILD=0 ld.lld" "$out" "$WILD_CC_MOLD_DIR/ld.mold"

# 3. Compile-only invocation passes through unchanged without -B injection or TSV log entry
reset_case
STUB_CALLS="$TMP/calls.log" "$DRIVER" -c foo.c -o foo.o 2>"$TMP/stderr.log"
assert_eq "3a compile-only call" "$(cat "$TMP/calls.log")" "CALL: [-c] [foo.c] [-o] [foo.o]"
[ ! -s "$TMP/stderr.log" ] || fail "3b: compile-only wrote stderr: $(cat "$TMP/stderr.log")"
[ ! -e "$WILD_CC_LOG" ] || fail "3c: compile-only wrote TSV log"

# 4a. Rust link: Stage 1 (Wild) succeeds
reset_case
STUB_CALLS="$TMP/calls.log" \
  "$DRIVER" -nodefaultlibs -o "$TMP/out1" -B /sysroot/gcc-ld -fuse-ld=lld foo.o 2>"$TMP/stderr.log"
call1=$(cat "$TMP/calls.log")
[ "$(wc -l <"$TMP/calls.log")" -eq 1 ] || fail "4a: expected 1 cc call, got: $call1"
case "$call1" in
  *"[-B$WILD_CC_WILD_DIR]"*"[-Wl,--thread-count="*"]"*) ;;
  *) fail "4a: missing wild -B or --thread-count in: $call1" ;;
esac
case "$call1" in
  *"/sysroot/gcc-ld"*|*"-fuse-ld=lld"*) fail "4a: did not strip rustc lld flags: $call1" ;;
esac
[ ! -s "$TMP/stderr.log" ] || fail "4a: expected silent stderr, got: $(cat "$TMP/stderr.log")"
assert_eq "4a TSV" "$(tail -n 1 "$WILD_CC_LOG" | cut -f2-5)" "$(printf 'wild\t0\t-\t-')"
assert_eq "4a mode" "$(tail -n 1 "$WILD_CC_LOG" | cut -f7)" "args"

# 4b. Rust link: Stage 1 fails, Stage 2 (mold) succeeds
reset_case
STUB_FAIL_WILD=1 STUB_CALLS="$TMP/calls.log" \
  "$DRIVER" -nodefaultlibs -o "$TMP/out2" -B /sysroot/gcc-ld -fuse-ld=lld foo.o 2>"$TMP/stderr.log"
[ "$(wc -l <"$TMP/calls.log")" -eq 2 ] || fail "4b: expected 2 cc calls, got $(wc -l <"$TMP/calls.log")"
call2=$(sed -n '2p' "$TMP/calls.log")
case "$call2" in
  *"[-B$WILD_CC_MOLD_DIR] [-fuse-ld=mold] [-Wl,--threads="*"]"*) ;;
  *) fail "4b: stage 2 args wrong: $call2" ;;
esac
assert_eq "4b fallback line count" "$(grep -c '^wild-cc: FALLBACK mold linked ' "$TMP/stderr.log")" "1"
assert_eq "4b TSV" "$(tail -n 1 "$WILD_CC_LOG" | cut -f2-5)" "$(printf 'mold\t1\t0\t-')"

# 4c. Rust link: Stage 1 and Stage 2 fail, Stage 3 (original rustc lld args) succeeds
reset_case
STUB_FAIL_WILD=1 STUB_FAIL_MOLD=1 STUB_CALLS="$TMP/calls.log" \
  "$DRIVER" -nodefaultlibs -o "$TMP/out3" -B /sysroot/gcc-ld -fuse-ld=lld foo.o 2>"$TMP/stderr.log"
[ "$(wc -l <"$TMP/calls.log")" -eq 3 ] || fail "4c: expected 3 cc calls, got $(wc -l <"$TMP/calls.log")"
call3=$(sed -n '3p' "$TMP/calls.log")
assert_eq "4c stage 3 original args" "$call3" "CALL: [-nodefaultlibs] [-o] [$TMP/out3] [-B] [/sysroot/gcc-ld] [-fuse-ld=lld] [foo.o]"
assert_eq "4c fallback line count" "$(grep -c '^wild-cc: FALLBACK lld linked ' "$TMP/stderr.log")" "1"
assert_eq "4c TSV" "$(tail -n 1 "$WILD_CC_LOG" | cut -f2-5)" "$(printf 'lld\t1\t1\t0')"

# 4d. WILD_CC_FORCE_MOLD=1 skips Stage 1 and links directly with Stage 2 (silent stderr)
reset_case
WILD_CC_FORCE_MOLD=1 STUB_CALLS="$TMP/calls.log" \
  "$DRIVER" -nodefaultlibs -o "$TMP/out4" -B /sysroot/gcc-ld -fuse-ld=lld foo.o 2>"$TMP/stderr.log"
[ "$(wc -l <"$TMP/calls.log")" -eq 1 ] || fail "4d: expected 1 cc call"
case "$(cat "$TMP/calls.log")" in
  *"[-B$WILD_CC_MOLD_DIR] [-fuse-ld=mold]"*) ;;
  *) fail "4d: expected mold directly, got: $(cat "$TMP/calls.log")" ;;
esac
[ ! -s "$TMP/stderr.log" ] || fail "4d: expected silent stderr, got: $(cat "$TMP/stderr.log")"
assert_eq "4d TSV" "$(tail -n 1 "$WILD_CC_LOG" | cut -f2-5)" "$(printf 'mold\t-\t0\t-')"

# 4e. CMTY_WILD=0 skips Stage 1 and links directly with Stage 2 (silent stderr)
reset_case
CMTY_WILD=0 STUB_CALLS="$TMP/calls.log" \
  "$DRIVER" -nodefaultlibs -o "$TMP/out5" -B /sysroot/gcc-ld -fuse-ld=lld foo.o 2>"$TMP/stderr.log"
[ "$(wc -l <"$TMP/calls.log")" -eq 1 ] || fail "4e: expected 1 cc call"
case "$(cat "$TMP/calls.log")" in
  *"[-B$WILD_CC_MOLD_DIR] [-fuse-ld=mold]"*) ;;
  *) fail "4e: expected mold directly, got: $(cat "$TMP/calls.log")" ;;
esac
[ ! -s "$TMP/stderr.log" ] || fail "4e: expected silent stderr, got: $(cat "$TMP/stderr.log")"
assert_eq "4e TSV" "$(tail -n 1 "$WILD_CC_LOG" | cut -f2-5)" "$(printf 'mold\t-\t0\t-')"

# 5. @response-file invocation expands, rewrites @rsp for Stage 1, and records rsp mode in TSV log
reset_case
printf '%s\n' -nodefaultlibs -o "$TMP/out_rsp" -B /sysroot/gcc-ld -fuse-ld=lld foo.o >"$TMP/in.rsp"
STUB_CALLS="$TMP/calls.log" STUB_RSP_CAPTURE="$TMP/rsp.captured" \
  "$DRIVER" "@$TMP/in.rsp" 2>"$TMP/stderr.log"
call_rsp=$(cat "$TMP/calls.log")
case "$call_rsp" in
  *"[-B$WILD_CC_WILD_DIR]"*"[@$TMP/wild-cc-rsp."*"]") ;;
  *) fail "5a: expected rewritten @rsp arg, got: $call_rsp" ;;
esac
[ -f "$TMP/rsp.captured" ] || fail "5b: stub did not capture rewritten rsp file"
if grep -qE '/sysroot/gcc-ld|-fuse-ld=lld' "$TMP/rsp.captured"; then
  fail "5c: rewritten rsp file still contains rustc lld args: $(cat "$TMP/rsp.captured")"
fi
grep -qx -- '-nodefaultlibs' "$TMP/rsp.captured" || fail "5d: rewritten rsp missing -nodefaultlibs"
assert_eq "5e TSV" "$(tail -n 1 "$WILD_CC_LOG" | cut -f2-5)" "$(printf 'wild\t0\t-\t-')"
assert_eq "5f mode" "$(tail -n 1 "$WILD_CC_LOG" | cut -f7)" "rsp"

# 6. WILD_CC_THREADS=3 passes -Wl,--thread-count=3 to Stage 1 and -Wl,--threads=3 to Stage 2
reset_case
WILD_CC_THREADS=3 STUB_FAIL_WILD=1 STUB_CALLS="$TMP/calls.log" \
  "$DRIVER" -nodefaultlibs -o "$TMP/out6" -B /sysroot/gcc-ld -fuse-ld=lld foo.o 2>"$TMP/stderr.log"
call_t1=$(sed -n '1p' "$TMP/calls.log")
call_t2=$(sed -n '2p' "$TMP/calls.log")
case "$call_t1" in
  *"[-Wl,--thread-count=3]"*) ;;
  *) fail "6a: stage 1 missing -Wl,--thread-count=3: $call_t1" ;;
esac
case "$call_t2" in
  *"[-Wl,--threads=3]"*) ;;
  *) fail "6b: stage 2 missing -Wl,--threads=3: $call_t2" ;;
esac

echo "PASS: wild-cc.test.sh (all stub tests passed)"
