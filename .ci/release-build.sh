#!/usr/bin/env bash
# The files of a ccmp release, made by the release run (`cidr release build`; the tests ran on the commit):
#   ccmp   one static x86_64 Linux binary (musl, linked by the toolchain's own rust-lld), named
#          ccmp-v<version>-x86_64-unknown-linux-musl.
#   wild-cc  the link driver as it stands in wild-cc/, its two placeholders unfilled (wild-cc-v<version>), and the real-link test a
#          packager runs on the installed driver (test-wild-cc-v<version>.sh). Nothing is compiled.
#   mac-cross  the files of mac-cross/ (script, zig shim, SDK pin, install check, README) as mac-cross-v<version>.tar.gz.
# The version and the output directory come from the release run; promotion adds SHA256SUMS.
set -euo pipefail
: "${CIDR_RELEASE_DIR:?run by cidr release build}"
: "${CIDR_RELEASE_VERSION:?run by cidr release build}"
target=x86_64-unknown-linux-musl
root=$(git rev-parse --show-toplevel)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
git -C "$root" archive HEAD | tar -x -C "$work"
export CARGO_TARGET_DIR="$work/target"
# No compiler cache or wrapper of the job's environment may touch the release's bytes: the same commit must give the same file on any
# machine (a rebuild by a reviewer compares the checksum).
export RUSTC_WRAPPER='' RUSTC_WORKSPACE_WRAPPER='' CARGO_BUILD_RUSTC_WRAPPER='' CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER=''
# The runner slot's cache profile sets CARGO_INCREMENTAL=1, which lays the code out differently: the release is never incremental.
export CARGO_INCREMENTAL=0

# The locked sources are fetched first, so that every directory the build reads from exists when the path prefixes are listed below
# (a cargo home that has never built this tree holds none of them yet, and its paths would stay in the binary).
(cd "$work" && cargo fetch --locked --target "$target")

sysroot=$(rustc --print sysroot)
host=$(rustc -vV | sed -n 's/^host: //p')
cargo_home=${CARGO_HOME:-$HOME/.cargo}
# Build paths end up in panic messages: map every local prefix to a neutral one, so the binary names no machine.
remap=(--remap-path-prefix="$work=/src" --remap-path-prefix="$sysroot=/rustc")
for src in "$cargo_home"/registry/src/*/ "$cargo_home"/git/checkouts/; do
  [ -d "$src" ] && remap+=(--remap-path-prefix="${src%/}=/cargo")
done
export CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER="$sysroot/lib/rustlib/$host/bin/rust-lld"
export CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_RUSTFLAGS="-C linker-flavor=ld.lld -C target-feature=+crt-static -C strip=symbols ${remap[*]}"

# ccmp's dependencies are pure Rust (no C code), so the musl target needs no C compiler.
grep -q "^version = \"$CIDR_RELEASE_VERSION\"$" "$work/ccmp/Cargo.toml" || { echo "ccmp/Cargo.toml does not say version $CIDR_RELEASE_VERSION" >&2; exit 1; }
# The toolchain is part of what the checksum means: say which one made this file.
rustc -vV >&2
cd "$work"
cargo build --locked --release --target "$target" -p ccmp
out="$CIDR_RELEASE_DIR/ccmp-v${CIDR_RELEASE_VERSION}-$target"
install -m 0755 "$CARGO_TARGET_DIR/$target/release/ccmp" "$out"
# A release binary must be static and carry no build path.
file -b "$out" | grep -q 'static' || { echo "$out is not statically linked: $(file -b "$out")" >&2; exit 1; }
if grep -a -q -E "$work|$cargo_home|$sysroot" "$out"; then echo "a build path is left in $out" >&2; exit 1; fi
env -i "$out" --help >/dev/null || { echo "$out does not start" >&2; exit 1; }
# And it answers with the released version, as the release record names it.
[ "$(env -i "$out" --version)" = "ccmp $CIDR_RELEASE_VERSION" ] || { echo "$out --version does not name $CIDR_RELEASE_VERSION" >&2; exit 1; }
# The two wild-cc files, from the same tree of the commit.
for pair in "wild-cc:wild-cc-v$CIDR_RELEASE_VERSION" "test-wild-cc.sh:test-wild-cc-v$CIDR_RELEASE_VERSION.sh"; do
  install -m 0755 "$work/wild-cc/${pair%%:*}" "$CIDR_RELEASE_DIR/${pair#*:}"
done
# mac-cross, from the same tree. Fixed order, owner and time, so the same commit gives the same archive.
tar --sort=name --owner=0 --group=0 --numeric-owner --mtime=@0 -C "$work" -cf - mac-cross | gzip -n > "$CIDR_RELEASE_DIR/mac-cross-v$CIDR_RELEASE_VERSION.tar.gz"
