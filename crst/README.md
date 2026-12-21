# crst

<!-- ccid:security:begin (rendered by ccid render; do not edit by hand) -->
**Security and dependencies:** watched by Renovate (with OSV vulnerability alerts); an update is merged only when its tests pass. See the [security policy](SECURITY.md).
<!-- ccid:security:end -->

The general Rust build environment: shell and Python tools that give many parallel build lanes one shared compiler cache,
one job budget and one credential-sandbox entry, and measure what a command costs. It was the `cmty-build` tool folder of
the cmtymeet lanes; this repository is that folder moved as it is (same behaviour, same file names and environment
variable names), with the machine-specific values turned into settings.

## Settings

Everything machine-specific comes from the environment; `settings.example` lists every variable with an invented value.
Use it as `~/.config/crst/settings` (the systemd units read it as an `EnvironmentFile`) or `set -a; . ./settings; set +a`.

| Variable | Meaning | Default |
|---|---|---|
| `CRST_ROOT` | this directory; every tool finds it from its own path, a sourced `build-env.sh` needs it set outside bash | the tool's own directory |
| `CRST_SCRATCH` | root of the lane state: lane directories (`<lane>/target`, `logs`, `ws`, `tmp`, `STATE`), `ws/cmeet`, `sccache`, `xtask-bin`, `measure4.jsonl`, `capacity`, `lockrefresh` | `~/.local/state/crst` |
| `CRST_HOST_NAME` | the name of this machine's directory below `/caches/workspaces` in the prepared caches layout | `host` |
| `CRST_CSANDBOX_SHIMS` | directory of the credential-sandbox shims that `build-env.sh` puts first on `PATH`; unset = no shims | unset |

The tool-specific overrides keep their names: `CMTY_NO_JOBSERVER`, `CMTY_THP`, `CMTY_CC`/`CMTY_CXX`, `CMTY_TARGET_SEED`,
`CMTY_NO_TARGET_SEED`, `CMTY_XTASK_BIN_ROOT`, `CMTY_XTASK_CARGO`, `CMTY_DYLIB`, `CMTY_CACHE_LAYOUT`, `CMTY_CACHES_ROOT`,
`CMTY_LANDS_MAX`, `CMTY_SCCACHE_BIN`, `LANE_SCRATCH`, `LANE_IDLE_HOURS`, `CBUILD_CPU_CORES`.

The `systemd/` units are examples for an install under `~/.local/share/crst` (link or copy the files into
`~/.config/systemd/user/`); none is enabled by this repository.

## Tools

- `build-env.sh`: source it in every shell that runs cargo (shared `~/.cargo`, `RUSTC_WRAPPER=kache-corbet` with `sccache-corbet` as its fallback, no `CARGO_*` overrides). It puts the credential-sandbox shims (`CRST_CSANDBOX_SHIMS`) first on `PATH`, so cargo, rustc, cargo-nextest, npm/npx/pnpm and go run inside the sandbox in any shell that sources it (`CSANDBOX=off` is the one documented escape). Never call a toolchain binary by absolute path (`~/.cargo/bin/cargo`, `~/.rustup/toolchains/.../rustc`): that is the remaining way around the sandbox.
- `cbuild <lane> <sub> [args]`: cargo with `--target-dir` as a flag; prints only errors and test summaries, the full log stays in the lane's `logs/`.
- `xtask-bin`: `cbuild <lane> xtask` runs a PREBUILT xtask: one binary per key `$CRST_SCRATCH/xtask-bin/<tools/xtask tree>-<hash of toolchain line, cargo config chain incl. the fleet profile, included files outside tools/xtask>/xtask`, built once under a lock (one shared `.target`, atomic rename), exec'd with the environment `cargo xtask` gives it. A lane with a writable cmeet uses its own tree (uncommitted edits included); read-only lanes use the shared root's. `CMTY_XTASK_CARGO=1` = the old `cargo xtask` path for one call. Key directories unused for 14 days are removed. Test: `test_xtask_bin.py`.
- `lane-new <lane>`: creates the standard lane layout and a STATE file. `lane-convert <lane>` converts an existing lane with the xtask of the shared root.
- `lane-cleanup.sh [--apply]`: removes the cargo target directories of idle, fully merged lanes (a lane is `$CRST_SCRATCH/<lane>` with a `.cmeet-lane` marker; idle = nothing changed for `LANE_IDLE_HOURS`, default 24; every repository checkout of the lane must be contained in `origin/main`). Default is a dry run. Unit and timer: `systemd/lane-cleanup.{service,timer}`.
- `measure4 [--label NAME] [--path DIR]... [--guard] -- COMMAND`: measures one command in its own systemd scope along four lanes: CPU (CPU-s + wall), RAM (cgroup peak incl. swap, largest process), IO (bytes read/written via getrusage: ZFS writes bypass cgroup io.stat), storage (bytes/files of each `--path` before/after). History: `$CRST_SCRATCH/measure4.jsonl`.
- `cmty-capacity [sample]`: capacity sampler and advice (ADD / HOLD / SHED) for the lanes; unit and timer in `systemd/`.
- `cmty-lock-refresh.sh`: the nightly refresh of the owned git pins of every committed `Cargo.lock` in the integration root (`$CRST_SCRATCH/ws/cmeet`), one round, verify, one push; unit and timer in `systemd/`.
- `check-shell-env`: the CI check-shell's environment for a lane build, evaluated once per shell content and cached under `${XDG_CACHE_HOME:-~/.cache}/cmty-build/check-shell`.

Why: sccache keys Rust compilations on every `CARGO_*` variable, so per-lane `CARGO_HOME`/`CARGO_TARGET_DIR` made 99.8 % of lookups miss. The link driver `wild-cc` (Wild, mold as the fallback, rustc's own link as the last retry) is named by the cargo profile and is not part of this repository.

## Global jobserver and THP

- `cmty-jobserver.service` (`cmty-jobserverd`): holds two FIFO token pools (daemon defaults main 26, background 12). `jobserver-env.sh` (sourced by `build-env.sh`) exports `MAKEFLAGS`/`CARGO_MAKEFLAGS` so every cargo/rustc of every lane draws from them, and `RUST_TEST_THREADS=4` (override per run). Opt out: `CMTY_NO_JOBSERVER=1`.
- `nothp`: exec wrapper doing `prctl(PR_SET_THP_DISABLE)`; `cbuild` runs everything through it (and `sccache.service` starts the server with it; restart sccache when no build is running). `CMTY_THP=1` disables it.
- `vmrate [s]`: `/proc/vmstat` reclaim/THP/swap rates.

## sccache only inside its service

- `sccache.service` is the ONLY place a sccache server runs. It is `Type=notify` and runs `sccache-serve`, which keeps the server in the foreground as its child, pings the systemd watchdog (`WatchdogSec=180`) after every healthy check (the port accepts a connection AND `sccache --show-stats` answers) and keeps pinging through slow or busy failures; it withholds the ping only after 10 failed checks in a row with no server CPU for 300 s, and exits when the server dies (`Restart=always`). A hung server is restarted after the watchdog expires, a dead one within 2 s, and a worker's `sccache --stop-server` becomes a restart. `sccache-serve` takes over from a foreign server on the port (asks it to stop first). `sccache-pool-heal` is its helper.
- sccache 0.18 has no setting against client-side auto-start (`connect_or_start_server` starts a server on ConnectionRefused). So `build-env.sh` exports `RUSTC_WRAPPER=kache-corbet` (kache in front of `sccache-corbet`, its fallback) and `CC`/`CXX` as `sccache-corbet cc|c++` (override `CMTY_CC`/`CMTY_CXX`): the fleet wrapper in front of the real sccache, which runs the compiler directly when the cache is unreachable, so a cache outage costs speed, not the build. The value of `CC` is part of the fingerprint of every C build script. `wrap/sccache`, `sccache-wrap` and `sccache-up` remain (`sccache-wrap` checks the port and calls `sccache-up`, which starts the `sccache.service` UNIT under a lock) but `build-env.sh` and `cbuild` do not call them.
- Tests: `test-sccache-wrap.sh`, `test-sccache-cc.sh` (hermetic: stub sccache and systemctl, private port).

## Target seeding and the cache layout

- `cache_layout.py` (PREPARED, NOT ACTIVE): the one source of truth for where lane build outputs live (targets, TMPDIRs, smoke runs and their binaries, the binstore). `LAYOUT = "scratch"` keeps the paths below `$CRST_SCRATCH`; `"caches"` moves them below `/caches` (one dataset per reflink family). Test: `test_cache_layout.py`.
- `target-seed <dir> [--dry] [--from <warm dir>]` seeds a NEW cargo target directory with `cp -a --reflink=always` of `debug/deps`, `debug/build` and `debug/.fingerprint` from the best idle warm sibling. Called by `cbuild` (lane `target`) and by xtask for every new directory it creates. Fail-safe: a failed clone, a busy source (a cargo holds its lock) or the 180 s cap leaves an EMPTY directory, never a slow copy. `<dir>/.seed` records the outcome. OFF by default (kache caches these units now): `CMTY_TARGET_SEED=1` opts in for one run; `CMTY_NO_TARGET_SEED=1` disables. Source ranking: same directory name in other lanes, by overlap of the lanes' workspace member lists minus 0.03 per day of age. `du` on a seeded directory counts cloned blocks twice; real usage is `zfs list` of the dataset. Test: `test-target-seed.sh` (needs a cargo whose `debug/deps` sits in the target directory and a reflink-capable filesystem).

## Third-party dylib for lane test builds (opt-in `CMTY_DYLIB=1`)

- `cmty-dylib prepare --target-dir <dir> -- <cargo test args>`: generates the crate `cmtymt-dylib` (crate-type dylib; like `bevy_dylib` it only `use`s the closure) for exactly that selection's third-party crates and features (`cargo tree`) into `<workspace root>.dylib/<key>/` (its own workspace with the root's lock, `[patch]` and `[profile]`), builds it into the lane target and prints `CMTY_DYLIB_LIB=<.so>`. Each selection keeps its own shared object, so no test binary ever loads one it was not linked against (newest 4 kept). Prints nothing (= static build) for an explicit `--target`, a selection without third-party crates, or any failure.
- `cmty-dylib-wrap`: the `RUSTC_WRAPPER` in front of kache-corbet (`CMTY_DYLIB_NEXT`). The dylib unit gets `-C prefer-dynamic` plus one libstd copy next to it; `--test` units get `--cfg cmtymt_dylib --check-cfg cfg(cmtymt_dylib) --extern cmtymt_dylib=<.so>` and RUNPATH `$ORIGIN`. Every other unit: identical argv, identical cache key. Never as `RUSTC_WORKSPACE_WRAPPER` (kache does not cache behind it).
- `cbuild <lane> test …` with `CMTY_DYLIB=1` runs prepare in its own scope, then the build through the wrapper. A test root opts in with one inert block (`#[allow(unexpected_cfgs)] mod cmtymt_dylib_link { #[cfg(all(cmtymt_dylib, not(target_family = "wasm")))] use cmtymt_dylib; }`, with the lint expectations the root's own lints need).
- Never mix: cargo's fingerprint does not see wrapper flags, so a test unit keeps its linkage (static or dynamic) until it is rebuilt. Test: `test-cmty-dylib.sh`.

## Tests

`python3 -I test_cache_layout.py`, `python3 -I test_xtask_bin.py`, `bash test-sccache-wrap.sh`, `bash test-sccache-cc.sh`,
`bash test-cmty-dylib.sh` (builds two small crates), `bash test-target-seed.sh` (see above). They are declared as the
`tests` check in `.ci/ccid.toml`, except the last two, which need a builder with cargo and a reflink-capable filesystem.

## Licence

LGPL-3.0-only WITH LGPL-3.0-linking-exception; see `LICENSE`, `LICENSES/` and `REUSE.toml`.
