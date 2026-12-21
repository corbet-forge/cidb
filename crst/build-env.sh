# Shared Rust build environment for every cmtymeet lane (ONE cache system with CI).
# Source it, then pass the target directory as a FLAG:  cargo check --target-dir "$CRST_SCRATCH/<lane>/target"
# One compiler cache for lanes, agents' plain cargo and CI: kache-corbet (local store /caches/kache/agents + the trusted
# remote), whose config names the fleet's sccache-corbet as the fallback. Two producers in one target dir broke builds
# (our sccache-wrap next to kache-built units, E0514/E0460), so every lane build uses exactly this wrapper.
# Cache-key rules: rustc = rustup stable; RUSTFLAGS empty; CARGO_HOME exactly ~/.cargo; the profile only
# as cargo CONFIG (home-manager's include of ccid's profiles/dev.toml), never CARGO_PROFILE_* env; no CARGO_* env that CI
# does not carry; no CARGO_TARGET_DIR (pass --target-dir; the wrappers drop it anyway).
# The settings come from the environment (settings.example): CRST_ROOT is this directory, CRST_SCRATCH the lane state root.
if [ -z "${CRST_ROOT:-}" ]; then
    if [ -n "${BASH_VERSION:-}" ]; then CRST_ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
    else echo "build-env.sh: set CRST_ROOT to the directory of crst" >&2; return 1; fi
fi
export CRST_ROOT CRST_SCRATCH="${CRST_SCRATCH:-$HOME/.local/state/crst}"
[ -r "$HOME/.nix-profile/etc/profile.d/hm-session-vars.sh" ] && . "$HOME/.nix-profile/etc/profile.d/hm-session-vars.sh"
unset CARGO_TARGET_DIR CARGO_BUILD_TARGET_DIR CARGO_INCREMENTAL CARGO_BUILD_JOBS RUSTFLAGS CARGO_ENCODED_RUSTFLAGS CARGO_BUILD_RUSTFLAGS
unset CARGO_PROFILE_DEV_DEBUG CARGO_PROFILE_TEST_DEBUG CARGO_PROFILE_RELEASE_DEBUG
export CARGO_HOME="$HOME/.cargo" CARGO_TERM_COLOR=never
export RUSTC_WRAPPER="$HOME/.nix-profile/bin/kache-corbet"
# C/C++ compiled by build scripts (aws-lc-sys, ring, sqlite) through the fleet's sccache-corbet. The value of CC is part of
# every C build script's fingerprint: changing it reruns those build scripts once per target directory. It must therefore be the
# SAME string as CI's (catalog/ci-cache-profile.json env.all, BG1): the bare wrapper name, resolved on PATH (the
# home-manager profile has it, the runner and the job image have it), never an absolute path - an absolute path is itself a
# different fingerprint. Measured on the cvld shape: a lane/CI CC mismatch re-runs 6 build scripts and recompiles 12 units
# (51 compile-s, 44 s wall) on an otherwise warm build.
export CC="${CMTY_CC:-sccache-corbet cc}" CXX="${CMTY_CXX:-sccache-corbet c++}"
# One global jobserver for all lanes + test-thread cap; see jobserver-env.sh.
. "$CRST_ROOT/jobserver-env.sh"

# Test harnesses run at most 4 threads each (cache first, compile last). Many lanes run test
# binaries at once; with one thread per core each, 65 binaries drove the load past 130 on 32 cores without finishing sooner.
# Overridable per run. Not a compiler flag, so it does not change any sccache key.
export RUST_TEST_THREADS="${RUST_TEST_THREADS:-4}"

# wasm32 builds: crates with C parts (ring) need a wasm-capable C compiler and archiver on this host (found).
export CC_wasm32_unknown_unknown="${CC_wasm32_unknown_unknown:-clang}"
export AR_wasm32_unknown_unknown="${AR_wasm32_unknown_unknown:-llvm-ar}"

# Concurrent land pipelines (xtask landcap; default 2): 3 since then. The host sat ~47 % idle at load ~20
# with 9 lands queued behind 2 slots; today's lands are far cheaper (fail-fast, one test binary per crate, Wild). The cap
# exists because 5 lands at load 166 ran 2-3x slower and flaked load-sensitive journey rows: watch row flakes before 4.
# Not a compiler setting (xtask reads it; no CARGO_* key).
export CMTY_LANDS_MAX="${CMTY_LANDS_MAX:-3}"
# Land batching is ON by default (xtask); new briefs do not set CMEET_BATCH=0 (EVAL-RULES). An explicit CMEET_BATCH=0 is
# respected again: forcing batching put lanes into batch workspaces that lack gitignored,
# generated test support (cfyr tests/owner/mod.rs), so batched lands failed at cargo fmt --check until xtask fixes that.

# STOPGAP until the ccid coverage port retires the Python helpers: .github/test-source-
# coverage.py imports check-source-coverage.py and leaves .github/__pycache__/*.pyc inside a commands check's declared
# inputs, so cmnp never publishes a computed moon result. Same value as the CI runners; the land's
# S2.5 child keeps it (civerdict only drops CARGO_* run vars and library paths). Not a compiler key.
export PYTHONDONTWRITEBYTECODE=1

# Credential sandbox for EVERY shell that sources this file: csandbox's shims go first on PATH,
# so cargo, rustc, cargo-nextest, npm/npx/pnpm and go run sandboxed whatever PATH the caller started with. On a
# worker's own wrapper script sourced this file and ran cargo outside csandbox for ~85 minutes. Idempotent. Each shim finds
# the real tool past this exact (resolved) directory, and CSANDBOX_ACTIVE keeps cbuild's own csandbox call from nesting.
# `CSANDBOX=off` stays the one documented escape. Never call a toolchain binary by absolute path (~/.cargo/bin/cargo):
# that is the remaining way around the sandbox.
_csandbox_shims=$(readlink -f "${CRST_CSANDBOX_SHIMS:-/nonexistent}" 2>/dev/null || true)
if [ -n "$_csandbox_shims" ] && [ -d "$_csandbox_shims" ]; then
    case ":$PATH:" in *":$_csandbox_shims:"*) ;; *) export PATH="$_csandbox_shims:$PATH" ;; esac
fi
unset _csandbox_shims
# Downloads through the fleet's cache fronts (downloads are slow, so they are cached). ONE source for lanes and CI: Home Manager writes ~/.config/fleet/fetch-env.sh, CI gets the same attrset
# (infra lib/ci-language-caches.nix `environment`). It sets only download bases (WASM_BINDGEN_DOWNLOAD_BASE, *_GIT_URL,
# RUSTUP_DIST_SERVER, npm/bun/pip registries): no compiler or cargo key changes. Harmless until the file exists.
# `if`, not `[ … ] && .`: this is the file's last command, and callers test the status of sourcing it (cbuild exits 1).
if [ -r "$HOME/.config/fleet/fetch-env.sh" ]; then . "$HOME/.config/fleet/fetch-env.sh"; fi
