#!/usr/bin/env bash
# test-mac-cross.sh: the install check of pkgs/mac-cross, also runnable by hand:
#   bash test-mac-cross.sh /path/to/mac-cross /path/to/zig-shim
# 1. the data file loader refuses what it must refuse, 2. the zig shim rewrites exactly the two arguments, 3. a real C link
# against the pinned SDK for both architectures (CoreFoundation + Security, minos 11.0), lipo, ad-hoc signature.
set -euo pipefail
MC=${1:?mac-cross}
SHIM=${2:?zig-shim}
t=$(mktemp -d)
trap 'rm -rf "$t"' EXIT
fail() { echo "FAIL: $*" >&2; exit 1; }

# --- 1. data file
cat > "$t/ok.toml" <<'T'
schema = 1
min_macos = "11.0"
[[artifact]]
name = "tool"
bin = "tool"
[artifact.env."aarch64-apple-darwin"]
VARIANT = "a"
[artifact.env."x86_64-apple-darwin"]
VARIANT = "x"
T
"$MC" check --config "$t/ok.toml" | grep -q "ok (1 artifacts" || fail "valid file refused"
"$MC" build --config "$t/ok.toml" --dry-run | grep -q "VARIANT=a cargo zigbuild --release --target aarch64-apple-darwin --locked --bin tool" || fail "dry-run line"
"$MC" build --config "$t/ok.toml" --dry-run | grep -q "VARIANT=x cargo zigbuild --release --target x86_64-apple-darwin" || fail "dry-run x86_64 line"
for bad in 'schema = 2' 'schema = 1
nonsense = true' 'schema = 1
[[artifact]]
name = "a/b"
bin = "x"' 'schema = 1
min_macos = "eleven"
[[artifact]]
name = "a"
bin = "a"' 'schema = 1
targets = ["x86_64-apple-darwin"]
universal = true
[[artifact]]
name = "a"
bin = "a"' 'schema = 1'; do
  printf '%s\n' "$bad" > "$t/bad.toml"
  if "$MC" check --config "$t/bad.toml" >/dev/null 2>&1; then fail "accepted: $bad"; fi
done
cat > "$t/tests.toml" <<'T'
schema = 1
targets = ["x86_64-apple-darwin"]
[[artifact]]
name = "t"
kind = "tests"
package = "p"
features = ["f"]
T
cat > "$t/two.toml" <<'T'
schema = 1
[[artifact]]
name = "b"
bin = "b"
[[artifact]]
name = "t"
kind = "tests"
package = "p"
targets = ["x86_64-apple-darwin"]
T
[ "$("$MC" build --config "$t/two.toml" --dry-run | grep -c 'aarch64-apple-darwin')" = 1 ] || fail "per-artifact targets: the tests artifact must build x86_64 only"
"$MC" build --config "$t/tests.toml" --dry-run | grep -q -- "cargo zigbuild --tests --message-format=json-render-diagnostics --target x86_64-apple-darwin --locked -p p --features f" || fail "tests dry-run line"

# --- 2. the shim, against a fake zig that prints its arguments one per line
cat > "$t/zig" <<'T'
#!/bin/sh
for a in "$@"; do printf '%s\n' "$a"; done
T
chmod +x "$t/zig"
got=$(ZIG_REAL="$t/zig" ZIG_MACOS_MIN=11.0 "$SHIM" cc -- -target aarch64-macos-none -Wl,-exported_symbols_list -Wl,/x/list -Wl,-dead_strip x.o | tr '\n' ' ')
want="cc -- -target aarch64-macos.11.0-none -Wl,-exported_symbols_list,/x/list -Wl,-dead_strip x.o -Wl,-headerpad_max_install_names "
[ "$got" = "$want" ] || fail "shim: got [$got] want [$want]"
got=$(ZIG_REAL="$t/zig" "$SHIM" cc -- -target x86_64-macos-none a b | tr '\n' ' ')
[ "$got" = "cc -- -target x86_64-macos-none a b -Wl,-headerpad_max_install_names " ] || fail "shim without ZIG_MACOS_MIN: [$got]"
got=$(ZIG_REAL="$t/zig" "$SHIM" cc -c -target x86_64-macos-none a.c | tr '\n' ' ')
[ "$got" = "cc -c -target x86_64-macos-none a.c " ] || fail "shim touched a compile-only call: [$got]"
got=$(ZIG_REAL="$t/zig" "$SHIM" cc -target x86_64-macos-none -Wl,-headerpad,0x100 a.o | tr '\n' ' ')
[ "$got" = "cc -target x86_64-macos-none -Wl,-headerpad,0x100 a.o " ] || fail "shim added a second headerpad: [$got]"
got=$(ZIG_REAL="$t/zig" "$SHIM" cc -target x86_64-linux-gnu a.o | tr '\n' ' ')
[ "$got" = "cc -target x86_64-linux-gnu a.o " ] || fail "shim touched a non-macOS link: [$got]"

# --- 3. a real link against the pinned SDK (-L <sdk>/usr/lib is what cargo-zigbuild passes too: without it zig 0.16 segfaults
#     resolving a framework's dependencies, zig 0.15 reports 'unable to resolve dependency /usr/lib/libobjc.A.dylib')
"$MC" doctor >/dev/null || fail "doctor"
cat > "$t/h.c" <<'T'
#include <CoreFoundation/CoreFoundation.h>
#include <Security/SecRandom.h>
int main(void) { unsigned char b[4]; CFStringRef s = CFSTR("mac-cross"); return SecRandomCopyBytes(kSecRandomDefault, 4, b) == 0 && CFStringGetLength(s) == 9 ? 0 : 1; }
T
for arch in aarch64 x86_64; do
  ZIG_REAL=$MAC_CROSS_ZIG ZIG_MACOS_MIN=11.0 "$SHIM" cc -target "$arch-macos-none" -isysroot "$MAC_CROSS_SDK" \
    -F"$MAC_CROSS_SDK/System/Library/Frameworks" -L"$MAC_CROSS_SDK/usr/lib" -framework CoreFoundation -framework Security -o "$t/h-$arch" "$t/h.c" 2> "$t/$arch.err" \
    || { cat "$t/$arch.err" >&2; fail "link $arch against the SDK"; }
done
cat > "$t/d.c" <<'T'
#include <CoreFoundation/CoreFoundation.h>
int main(void) { return CFStringGetLength(CFSTR("x")) == 1 ? 0 : 1; }
T
# determinism: two links of the same inputs differ (zig's LC_UUID, and the signature hash over it); normalised and signed with the same
# identifier they are identical
for arch in aarch64 x86_64; do
  for n in 1 2; do
    ZIG_REAL=$MAC_CROSS_ZIG ZIG_MACOS_MIN=11.0 "$SHIM" cc -target "$arch-macos-none" -isysroot "$MAC_CROSS_SDK" \
      -F"$MAC_CROSS_SDK/System/Library/Frameworks" -L"$MAC_CROSS_SDK/usr/lib" -framework CoreFoundation -o "$t/d$n-$arch" "$t/d.c"
    "$MC" normalize "$t/d$n-$arch"
    rcodesign sign --binary-identifier d "$t/d$n-$arch" "$t/s$n-$arch" >/dev/null 2>&1 || fail "rcodesign sign (determinism)"
  done
  cmp -s "$t/s1-$arch" "$t/s2-$arch" || fail "two builds of the same inputs did not sign to the same bytes ($arch)"
done
llvm-lipo -create -output "$t/h-fat" "$t/h-aarch64" "$t/h-x86_64"
rcodesign sign "$t/h-fat" "$t/h-signed" >/dev/null 2>&1 || fail "rcodesign sign"
[ "$(llvm-lipo -info "$t/h-signed" | grep -c -E 'x86_64|arm64')" -ge 1 ] || fail "lipo -info"
llvm-otool -arch x86_64 -L "$t/h-signed" | grep -q "CoreFoundation.framework" || fail "CoreFoundation not linked"
llvm-otool -arch arm64 -L "$t/h-signed" | grep -q "Security.framework" || fail "Security not linked"
for a in $(llvm-lipo -archs "$t/h-signed"); do
  llvm-otool -arch "$a" -l "$t/h-signed" | grep -q ' minos 11.0' || fail "minos 11.0 on slice $a"
done
[ "$(llvm-lipo -archs "$t/h-signed" | wc -w)" = 2 ] || fail "two slices"
echo "PASS: test-mac-cross (data file, shim, C link against the pinned SDK on two slices, lipo, ad-hoc signature, deterministic output)"
