#!/usr/bin/env bash
# Regression tests for wild-cc. Real links: rustc + cc + Wild + mold, no stubs.
#
# A packaging check can set WILD_CC to the built driver and WILD_CC_GCCLD to a directory holding ld.lld; the
# test then passes rustc the same `-fuse-ld=lld -B <gcc-ld>` pair that rustc >= 1.90 passes when bundled lld is
# present. Manually: WILD_CC=/path/to/wild-cc bash test-wild-cc.sh.
#
# 1 Wild links a rustc link (.comment "Linker: Wild"), log line `wild`, nothing on stderr
# 2 Wild rejects a link option (-Wl,--spare-dynamic-tags=5) -> the identical link runs with mold, one FALLBACK line, log `mold`
# 3 kache's linker query answers the private Wild `ld`; `--version` is cc's
# 7 an option Wild AND mold reject (-Wl,--warn-backrefs) -> rustc's own link (rust-lld), FALLBACK lld, log `lld`
# 4 CMTY_WILD=0 -> mold links;  5 neither on PATH -> rustc's own link unchanged;  6 a rustc response file is honoured
set -eu
W="${WILD_CC:-$(command -v wild-cc || true)}"
[ -n "$W" ] || { echo "SKIP: set WILD_CC to the driver under test"; exit 77; }
[ -n "${WILD_CC_TEST_BIN:-}" ] && export PATH="$WILD_CC_TEST_BIN:$PATH"
if [ -z "${WILD_CC:-}" ]; then
  command -v wild >/dev/null && command -v mold >/dev/null || { echo "SKIP: wild and mold must be on PATH"; exit 77; }
fi
gccld="${WILD_CC_GCCLD:-}"
if [ -z "$gccld" ]; then
  candidate="$(rustc --print sysroot 2>/dev/null || true)/lib/rustlib/x86_64-unknown-linux-gnu/bin/gcc-ld"
  [ -d "$candidate" ] && gccld=$candidate
fi
lld_args=()
[ -n "$gccld" ] && lld_args=(-C link-arg=-fuse-ld=lld -C link-arg=-B"$gccld")
T=$(mktemp -d); trap 'rm -rf "${T:?}"' EXIT
export WILD_CC_LOG="$T/links.tsv" TMPDIR="$T"
printf 'fn main() { let v: Vec<u64> = (1..=10).collect(); println!("sum {}", v.iter().sum::<u64>()); }\n' > "$T/h.rs"
fail() { echo "FAIL: $*"; exit 1; }
linker_of() { # Wild and lld write "Linker: <name>", mold writes "mold <version>"
  readelf -p .comment "$1" | sed -n -e 's/.*Linker: \([A-Za-z]*\).*/\1/p' -e 's/.*\] *\(mold\) [0-9].*/\1/p' | head -1
}
build() { # build <out> [extra rustc args]
  local o=$1; shift
  if ! rustc -C linker="$W" "${lld_args[@]}" "$@" -o "$T/$o" "$T/h.rs" 2> "$T/$o.err"; then
    echo "FAIL: rustc link for $o" >&2
    cat "$T/$o.err" >&2
    exit 1
  fi
  [ "$("$T/$o")" = "sum 55" ] || fail "$o does not run"
}
# 1
build a
[ "$(linker_of "$T/a")" = Wild ] || fail "1: linked by $(linker_of "$T/a"), not Wild"
[ ! -s "$T/a.err" ] || fail "1: stderr not empty: $(cat "$T/a.err")"
[ "$(tail -1 "$WILD_CC_LOG" | cut -f2-5)" = "$(printf 'wild\t0\t-\t-')" ] || fail "1: log $(tail -1 "$WILD_CC_LOG")"
# 2
build b -C link-arg=-Wl,--spare-dynamic-tags=5
[ "$(linker_of "$T/b")" = mold ] || fail "2: linked by $(linker_of "$T/b"), not mold"
[ "$(grep -c 'wild-cc: FALLBACK mold linked' "$T/b.err")" = 1 ] || fail "2: no single FALLBACK line: $(cat "$T/b.err")"
[ "$(tail -1 "$WILD_CC_LOG" | cut -f2-5)" = "$(printf 'mold\t1\t0\t-')" ] || fail "2: log $(tail -1 "$WILD_CC_LOG")"
# 7 (needs a real rust-lld; the package check supplies it in WILD_CC_GCCLD/RUSTFLAGS)
if [ -n "$gccld" ]; then
  build f -C link-arg=-Wl,--warn-backrefs
  [ "$(linker_of "$T/f")" = LLD ] || fail "7: linked by $(linker_of "$T/f"), not rust-lld"
  [ "$(grep -c 'wild-cc: FALLBACK lld linked' "$T/f.err")" = 1 ] || fail "7: no single FALLBACK lld line: $(cat "$T/f.err")"
  [ "$(tail -1 "$WILD_CC_LOG" | cut -f2-5)" = "$(printf 'lld\t1\t1\t0')" ] || fail "7: log $(tail -1 "$WILD_CC_LOG")"
else
  echo "SKIP 7: this rustc has no gcc-ld (no rust-lld to fall back to)"
fi
# 3
q=$("$W" -B"${gccld:-/nonexistent}" -print-prog-name=ld.lld)
"$q" --version 2>/dev/null | grep -q '^Wild' || fail "3: query answers $q, which is not Wild"
[ "$("$W" --version | head -1)" = "$(cc --version | head -1)" ] || fail "3: --version differs from cc"
# 4
CMTY_WILD=0 build c
[ "$(linker_of "$T/c")" = mold ] || fail "4: CMTY_WILD=0 linked by $(linker_of "$T/c")"
# 5
if [ -z "${WILD_CC:-}" ]; then
  mkdir "$T/bare"
  for t in cc gcc rustc python3 readelf; do p=$(command -v $t) && ln -s "$p" "$T/bare/$t"; done
  PATH="$T/bare" build d
  [ "$(linker_of "$T/d")" = LLD ] || fail "5: without wild/mold linked by $(linker_of "$T/d"), not rust-lld"
fi
# 6 a response file: rustc >= 1.99 passes one to the compiler; nixpkgs rustc 1.98 does not, so feed the driver a
# real link's argument vector as an @file (plus a long tail) and check that it keeps the response-file path. The tail stays short enough to be one argument
# list: a compiler wrapper may expand the @file again before it runs the compiler, and the kernel allows a quarter of the stack limit (2 MiB by default).
printf 'int main(void){return 0;}\n' > "$T/h.c"
cc -c -o "$T/h.o" "$T/h.c"
{
  printf '%s\n' -m64 "$T/h.o" -o "$T/e" -nodefaultlibs -lc -lgcc_s
  for i in $(seq 1 30000); do printf -- '-Wl,--defsym=wildcc_pad_%s=0\n' "$i"; done
} > "$T/long.args"
if ! "$W" "@$T/long.args" 2> "$T/e.err"; then cat "$T/e.err" >&2; fail "6: response-file link failed"; fi
"$T/e" || fail "6: response-file binary does not run"
[ "$(linker_of "$T/e")" = Wild ] || fail "6: long link linked by $(linker_of "$T/e"), not Wild"
[ "$(tail -1 "$WILD_CC_LOG" | cut -f2,7)" = "$(printf 'wild\trsp')" ] || fail "6: driver did not use a response file: $(tail -1 "$WILD_CC_LOG")"
# 8: the thread cap reaches Wild: strace counts the clones of one link; the uncapped pool takes one per core.
if command -v strace >/dev/null; then
  clones() { WILD_CC_THREADS=$1 strace -f -qq -e trace=clone,clone3 -o "$T/st.$1" "$W" "$T/h.o" -o "$T/h.out" -nodefaultlibs -lc -lgcc_s >/dev/null 2>&1 || true; grep -c 'clone' "$T/st.$1" || true; }
  printf 'int main(void){return 0;}\n' > "$T/h.c"; cc -c "$T/h.c" -o "$T/h.o" || fail "8: cc"
  c2=$(clones 2); c8=$(clones 8)
  [ "$c2" -lt "$c8" ] || fail "8: WILD_CC_THREADS has no effect on Wild's thread count ($c2 vs $c8 clones)"
fi
echo "PASS: test-wild-cc ($(wc -l < "$WILD_CC_LOG") links: $(cut -f2 "$WILD_CC_LOG" | sort | uniq -c | tr -s ' ' | tr '\n' ','))"
