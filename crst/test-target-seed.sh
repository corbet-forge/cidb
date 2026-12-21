#!/usr/bin/env bash
# Regression test for target-seed: first-party crates must rebuild in a seeded lane, third-party ones must be reused.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
T=$(mktemp -d); trap 'rm -rf "$T"' EXIT
mk() { mkdir -p "$1/fp/src" "$1/app/src"
  printf '[workspace]\nmembers=["fp","app"]\nresolver="2"\n' >"$1/Cargo.toml"
  printf '[package]\nname="fp"\nversion="0.1.0"\nedition="2021"\n[dependencies]\nitoa="1"\n' >"$1/fp/Cargo.toml"
  printf '[package]\nname="app"\nversion="0.1.0"\nedition="2021"\n[dependencies]\nfp={path="../fp"}\n' >"$1/app/Cargo.toml"
  printf 'fn main(){println!("{}",fp::f(1));}\n' >"$1/app/src/main.rs"; }
mk "$T/a"; mk "$T/b"
printf 'pub fn f(x:u32)->String{itoa::Buffer::new().format(x).to_string()}\n' >"$T/a/fp/src/lib.rs"
printf 'pub fn f(x:u32,y:u32)->String{itoa::Buffer::new().format(x+y).to_string()}\n' >"$T/b/fp/src/lib.rs"
printf 'fn main(){println!("{}",fp::f(1,2));}\n' >"$T/b/app/src/main.rs"
(cd "$T/a" && CARGO_TARGET_DIR="$T/a/target" cargo build --offline -q)
sleep 1; touch "$T/a/fp/src/lib.rs"   # seed artifacts newer than lane b sources would be the old failure; b's sources are older still
touch -d '2 days ago' "$T/b/fp/src/lib.rs" "$T/b/app/src/main.rs"
python3 "$here/target-seed" "$T/b/target" --from "$T/a/target" >/dev/null
! ls "$T"/b/target/debug/.fingerprint | grep -qE '^(fp|app)-' || { echo "FAIL: first-party fingerprint seeded"; exit 1; }
ls "$T"/b/target/debug/.fingerprint | grep -q '^itoa-' || { echo "FAIL: itoa not seeded"; exit 1; }
out=$(cd "$T/b" && CARGO_TARGET_DIR="$T/b/target" cargo build --offline 2>&1)
echo "$out" | grep -q 'Compiling fp ' || { echo "FAIL: fp not rebuilt"; echo "$out"; exit 1; }
echo "$out" | grep -q 'Compiling app ' || { echo "FAIL: app not rebuilt"; exit 1; }
! echo "$out" | grep -q 'Compiling itoa ' || { echo "FAIL: itoa rebuilt"; exit 1; }
echo "PASS"
