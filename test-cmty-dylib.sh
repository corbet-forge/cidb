#!/usr/bin/env bash
# test-cmty-dylib.sh: cmty-dylib + cmty-dylib-wrap on a throwaway workspace (one registry crate, offline).
#  1 without our tooling, the repo line changes nothing: same test results, byte-identical test binaries, bin and cdylib,
#    identical rustc argv for the lib and bin units (= same cache keys), no warning (the public/CI build)
#  2 with the tooling: test harnesses link libcmtymt_dylib_<key>.so + libstd dynamically; bin, cdylib, rlib, doctest static
#  3 those test binaries run from / without LD_LIBRARY_PATH (RUNPATH $ORIGIN + libstd copy)
#  4 a second selection gets its own key; the first selection's binary still runs
#  5 any explicit --target (cargo's other output layout) or a selection without third-party crates stays static (prepare prints nothing)
set -u
H=$(cd "$(dirname "$0")" && pwd)
T=$(mktemp -d "${TMPDIR:-/tmp}/test-cmty-dylib.XXXXXX")
trap 'rm -rf "$T"' EXIT
fail() { echo "FAIL $*"; exit 1; }
export CARGO_TERM_COLOR=never RUSTC_WRAPPER=; unset CARGO_TARGET_DIR CARGO_BUILD_TARGET_DIR RUSTFLAGS
ver=$(ls ~/.cargo/registry/cache/*/ 2>/dev/null | sed -n 's/^itoa-\(1\.[0-9.]*\)\.crate$/\1/p' | sort -V | tail -1)
rver=$(ls ~/.cargo/registry/cache/*/ 2>/dev/null | sed -n 's/^ryu-\(1\.[0-9.]*\)\.crate$/\1/p' | sort -V | tail -1)
[ -n "$ver" ] && [ -n "$rver" ] || { echo "SKIP: no itoa/ryu 1.x in the local registry cache"; exit 0; }
mkdir -p "$T/ws/app/src" "$T/ws/app/tests" "$T/ws/plain/src" "$T/ws/other/src"
cat > "$T/ws/Cargo.toml" <<EOF
[workspace]
resolver = "3"
members = ["app", "plain", "other"]
EOF
cat > "$T/ws/app/Cargo.toml" <<EOF
[package]
name = "app"
version = "0.0.0"
edition = "2024"
publish = false
[lib]
crate-type = ["rlib", "cdylib"]
[dependencies]
itoa = "=$ver"
EOF
printf '[package]\nname = "plain"\nversion = "0.0.0"\nedition = "2024"\npublish = false\n' > "$T/ws/plain/Cargo.toml"
echo '#[test] fn p() {}' > "$T/ws/plain/src/lib.rs"
printf '[package]\nname = "other"\nversion = "0.0.0"\nedition = "2024"\npublish = false\n[dependencies]\nryu = "=%s"\n' "$rver" > "$T/ws/other/Cargo.toml"
echo 'pub fn g(x: f64) -> String { ryu::Buffer::new().format(x).to_string() }' > "$T/ws/other/src/lib.rs"
cat > "$T/ws/app/src/lib.rs" <<'EOF'
/// ```
/// assert_eq!(app::f(42), "42");
/// ```
pub fn f(n: u32) -> String { itoa::Buffer::new().format(n).to_string() }
#[unsafe(no_mangle)]
pub extern "C" fn app_len(n: u32) -> u32 { f(n).len() as u32 }
EOF
echo 'fn main() { println!("{}", app::f(7)); }' > "$T/ws/app/src/main.rs"
echo '#[test] fn it() { assert_eq!(app::f(12), "12"); }' > "$T/ws/app/tests/it.rs"
LINE='
#[allow(unexpected_cfgs, reason = "cmtymt_dylib is set only by the lane tooling (cmty-dylib-wrap)")]
mod cmtymt_dylib_link {
    #[cfg(all(cmtymt_dylib, not(target_family = "wasm")))]
    #[expect(
        unused_imports,
        clippy::single_component_path_imports,
        reason = "links the cmtymt-dylib dependency dylib in lane test builds; inert elsewhere"
    )]
    use cmtymt_dylib;
}'
cd "$T/ws" || exit 1
cargo generate-lockfile --offline -q || fail "lockfile"
exes() { # exes <log of cargo test --no-run>: the test executables
  sed -n -e 's/.*(\(.*\/deps\/[^)]*\))$/\1/p' -e 's/^ *Executable `\(.*\/deps\/[^`]*\)`$/\1/p' "$1"; }
libargv() { # the rustc argv of every non-test unit of app, target dir and -C metadata/extra-filename kept
  grep -o 'Running `[^`]*--crate-name app [^`]*' "$1" | grep -v -- ' --test ' | sed "s#$2#<T>#g" | sort; }
hashes() { # every linked output (rlibs are not byte-reproducible even on a touch-only rebuild: compared by argv instead)
  for f in $(exes "$1") "$2"/debug/deps/libapp.so "$2"/debug/app; do
    printf '%s %s\n' "$(basename "$f" | sed 's/-[0-9a-f]\{16\}//')" "$(sha256sum < "$f" | cut -c1-16)"; done | sort; }
# 1: public build before and after the repo edit, no tooling
cargo test --offline --no-run -v --target-dir "$T/t0" 2> "$T/b0.log" || fail "1: build before"
hashes "$T/b0.log" "$T/t0" > "$T/h0"
cargo test --offline --target-dir "$T/t0" 2>&1 | grep -c '^test result: ok' > "$T/n0"
printf '%s\n' "$LINE" >> app/tests/it.rs
cargo test --offline --no-run -v --target-dir "$T/t1" 2> "$T/b1.log" || fail "1: build after"
[ "$(libargv "$T/b0.log" "$T/t0")" = "$(libargv "$T/b1.log" "$T/t1")" ] || fail "1: argv of the non-test units changed"
grep -q '^warning' "$T/b1.log" && fail "1: warning in the public build: $(grep -A3 '^warning' "$T/b1.log")"
hashes "$T/b1.log" "$T/t1" > "$T/h1"
diff "$T/h0" "$T/h1" > /dev/null || fail "1: outputs differ: $(diff "$T/h0" "$T/h1")"
cargo test --offline --target-dir "$T/t1" 2>&1 | grep -c '^test result: ok' > "$T/n1"
cmp -s "$T/n0" "$T/n1" || fail "1: test result count $(cat "$T/n0") -> $(cat "$T/n1")"
for f in $(exes "$T/b1.log"); do readelf -d "$f" | grep -q 'NEEDED.*lib\(std\|cmtymt\)' && fail "1: $f dynamic"; done
echo "ok 1 public build unchanged ($(wc -l < "$T/h1") linked outputs byte-identical, lib/bin argv identical, $(cat "$T/n1") result lines, no warning)"
# 2-3: the lane build
with() { # with <target dir> <cargo test args...>: cbuild's sequence
  local td=$1; shift
  so=$(python3 "$H/cmty-dylib" prepare --target-dir "$td" -- "$@" 2> "$T/prep.err" | sed -n 's/^CMTY_DYLIB_LIB=//p')
  CMTY_DYLIB_LIB="$so" CMTY_DYLIB_NEXT= RUSTC_WRAPPER="$H/cmty-dylib-wrap" cargo test --offline --target-dir "$td" "$@"; }
with "$T/t2" -p app --no-run 2> "$T/b2.log" || fail "2: lane build: $(tail -5 "$T/b2.log")"
[ -n "$so" ] || fail "2: no dylib: $(cat "$T/prep.err")"
so1=$so
for f in $(exes "$T/b2.log"); do
  n=$(readelf -d "$f" | grep -c 'NEEDED.*lib\(std-\|cmtymt_dylib_\)')
  case "$f" in */deps/it-*) [ "$n" = 2 ] || fail "2: $f NEEDED std+dylib: $n" ;;
               *) [ "$n" = 0 ] || fail "2: $f has no line, must stay static: $n" ;; esac
done
for f in "$T"/t2/debug/app "$T"/t2/debug/deps/libapp.so; do
  readelf -d "$f" | grep -q 'NEEDED.*lib\(std\|cmtymt\)' && fail "2: $f must stay static"
done
with "$T/t2" -p app --doc 2>&1 | grep -q '^test result: ok. 1 passed' || fail "2: doctest"
echo "ok 2 the test root with the line links dynamically; lib/bin harnesses without it, bin, cdylib, doctest static"
for f in $(exes "$T/b2.log"); do (cd / && env -u LD_LIBRARY_PATH "$f" -q > /dev/null 2>&1) || fail "3: direct run of $f"; done
echo "ok 3 direct runs without LD_LIBRARY_PATH"
# 4
with "$T/t2" --workspace --no-run 2> "$T/b4.log" || fail "4: second selection"
[ -n "$so" ] && [ "$so" != "$so1" ] || fail "4: expected a second key, got '$so' after '$so1'"
[ -f "$so1" ] || fail "4: first key's dylib removed"
for f in $(exes "$T/b2.log"); do (cd / && "$f" -q > /dev/null 2>&1) || fail "4: first selection's $f broke"; done
echo "ok 4 second selection has its own dylib, the first still runs"
# 5
host=$(rustc -vV | sed -n 's/^host: //p')
[ -z "$(python3 "$H/cmty-dylib" prepare --target-dir "$T/t5" -- --target wasm32-unknown-unknown 2>/dev/null)" ] || fail "5: wasm target"
[ -z "$(python3 "$H/cmty-dylib" prepare --target-dir "$T/t5" -- -p plain 2>/dev/null)" ] || fail "5: no third-party"
[ -z "$(python3 "$H/cmty-dylib" prepare --target-dir "$T/t5" -- -p app --target "$host" 2>/dev/null)" ] || fail "5: explicit host target"
echo "ok 5 other targets and dependency-free selections stay static"
echo "PASS test-cmty-dylib"
