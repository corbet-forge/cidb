# mac-cross: macOS artifacts of a Rust repository, built on Linux

`mac-cross build` cross-compiles a repository for `aarch64-apple-darwin` and `x86_64-apple-darwin` with cargo-zigbuild, joins the two
into a universal2 binary (llvm-lipo), signs ad-hoc (rcodesign, no key, no Apple account) and checks that every slice says the declared
minimum macOS. A repository opts in with ONE data file, `.ci/mac-cross.toml`; it carries no script of its own.

```toml
schema = 1
min_macos = "11.0"            # default; written into every slice (LC_BUILD_VERSION minos) and checked after the link
# targets = ["aarch64-apple-darwin", "x86_64-apple-darwin"]   # default
# locked = true               # --locked (default); false only for a repository that floats its owned crates before the build

[[artifact]]                  # a release binary: <out>/tool/{aarch64,x86_64}-apple-darwin/tool + <out>/tool/universal2/tool
name = "tool"
bin = "tool"                # --bin (and/or package = "x" for -p)
# features = ["a"], no_default_features = true, profile = "release"
[artifact.env."aarch64-apple-darwin"]   # per-slice environment (a variant id baked in with option_env!, say)
TOOL_VARIANT = "mac-arm64"
[artifact.env."x86_64-apple-darwin"]
TOOL_VARIANT = "mac-x86_64"

[[artifact]]                  # the test executables of the x86_64 slice, to run in a macOS test VM
name = "tool-tests"
kind = "tests"                # cargo zigbuild --tests; every executable is signed and listed in the manifest
package = "tool"
targets = ["x86_64-apple-darwin"]   # a subset of the file's targets (the arm64 slice cannot run in an x86 VM)
```

Run `mac-cross build` from the repository root, where the package is installed. Output: `<out>` (default `$CARGO_TARGET_DIR/mac-cross`, else `target/mac-cross`) holds the artifacts,
`SHA256SUMS` and `mac-cross.json` (tool versions, SDK hash, rustc, sha256/size/minos/seconds of every file). In CI it is one
`kind = "commands"` check in `.ci/ccid.toml`: `commands = [["mac-cross", "build"]]`; run it as the runner user, never as root
(the runner's CARGO_HOME and RUSTUP_HOME are written: two `rust-std` components for the active toolchain).

## The release, and what the packager pins

The release carries these files as `mac-cross-v<version>.tar.gz` beside `ccmp` (a change here is a `ccmp` release). The script is run as it is;
the deployer wraps it with the tools and the SDK, sets `MAC_CROSS_SDK`, `MAC_CROSS_SHIM`, `MAC_CROSS_ZIG` and `MAC_CROSS_SDK_PIN`, and runs
`test-mac-cross.sh <mac-cross> <shim>` on the installed package.

## What is pinned, and where it comes from

| Part | Source | Pin |
|---|---|---|
| zig, cargo-zigbuild, rcodesign, llvm (lipo, otool), rustup | nixpkgs, one pinned revision | the deployer's flake.lock |
| macOS SDK 14.4 | nixpkgs' `apple-sdk` fixed-output SOURCE: Apple's public Command Line Tools SDK package on swcdn.apple.com (no Apple account), unpacked with pbzx + cpio, `bin/ share/` and the Perl tree removed; cache.nixos.org serves the unpacked NAR (28 MiB), so a build host never contacts Apple | `sdk.json` (NAR hash; the packager checks it) and the nixpkgs revision |
| the zig shim | `zig-shim.sh` | this directory |

Only the final LINK needs the SDK (frameworks as `.tbd` stubs, headers): C crates compile with `zig cc` alone. A crate set that touches
only libSystem builds without it. The SDK in the store is the raw package; it lacks the libDER headers that nixpkgs' full `apple-sdk`
output adds, so a C file that includes `<Security/Security.h>` does not compile against it (Rust FFI crates never include C headers).

## What the shim fixes, and what mac-cross works around (all found 2026-11-10, ds-macspike and ds-macbuild)

1. cdylib crate types: rustc passes `-Wl,-exported_symbols_list -Wl,<file>`; zig takes the file as an input and loses the list, which kills
   every throw-away dylib a dependency declares (irpc, agent-session). The shim joins them (zig 0.14 to 0.17 all).
2. cargo-zigbuild hard-codes `-target …-macos-none`, so every binary says `minos 15.0`. The shim puts `ZIG_MACOS_MIN` into the triple.
3. zig leaves no spare room in an x86_64 Mach-O header, so `rcodesign sign` fails with "insufficient room to write code signature load
   command". The shim adds `-Wl,-headerpad_max_install_names` to every macOS link.
4. zig keeps every object file of a link open: a crate with hundreds of codegen units dies with `ProcessFdQuotaExceeded` at the usual soft
   limit of 1024 descriptors. mac-cross raises the soft limit to the hard one.
5. `-L <sdk>/usr/lib` must accompany `-F <sdk>/System/Library/Frameworks` (cargo-zigbuild passes both): without it zig 0.16 segfaults and
   zig 0.15 reports "unable to resolve dependency /usr/lib/libobjc.A.dylib".
6. `llvm-otool -l` prints only one slice of a fat file: minos is read per architecture (`llvm-lipo -archs`).

## Reproducible

Two builds of the same inputs differ in the Mach-O header only: zig gives every link a fresh `LC_UUID` (16 bytes) and, on the arm64 slice, signs with a
hash that covers it (32 more bytes); nothing else moves (same absolute paths or not). mac-cross replaces the UUID by the first 16 bytes of the sha256 of the
slice (UUID and signature blob left out) and signs with `--binary-identifier <output file name>` (rcodesign otherwise takes the temporary input's name). With both,
two builds of tool sign to byte-identical thin and universal2 files (MEASURED 2026-11-10: raw linker outputs of two builds differ in 16 / 48 bytes;
normalised and re-signed they are identical on both slices; the install check asserts it for a C program). `mac-cross normalize FILE...` does the first step alone.

## Not proven by Linux alone

The arm64 slice cannot run anywhere we have. The x86_64 slice runs in a macOS test VM. `rcodesign verify` is not
usable for ad-hoc signatures; `codesign -v` on a real Mac is the judge. Notarisation needs a paid Apple account and is out of scope.

## Licence (one line)

Apple's SDK licence grants the SDK for development on Apple-branded hardware; using it on Linux CI is the grey area every Linux-to-macOS
toolchain lives in (accepted 2026-11-10); nothing built here is published or notarised.

## Tests

`test-mac-cross.sh` runs as the install check of the package: the data-file loader refuses what it must refuse, the shim rewrites exactly its
arguments, and a real C program links against the pinned SDK for both architectures, lipo, ad-hoc signature, minos 11.0 on both slices.
