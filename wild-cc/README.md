# wild-cc

A three-stage Rust link driver for `x86_64-unknown-linux-gnu`:

1. **Wild** (`-B <wild_dir> -Wl,--thread-count=<N>`)
2. **mold** (`-B <mold_dir> -fuse-ld=mold -Wl,--threads=<N>`) when Wild exits non-zero
3. **rustc's own link** (original arguments unchanged, e.g. bundled `rust-lld`) when both Wild and mold exit non-zero

Compile-only invocations (`-c`, `-S`, `-E`, `-M`, `-MM`, `-fsyntax-only`, or links without `-nodefaultlibs` + `-o`) and compiler queries (`--version`, `-print-file-name=*`, `-print-search-dirs`, `-###`) pass directly to the environment's C compiler driver (`CC` when it names a single compiler executable, otherwise `cc` on `PATH`). Linker discovery queries (`-print-prog-name=ld|ld.lld|ld.wild`) answer with the active primary linker so build caches key on the linker that actually runs.

## Environment variables

| Variable | Purpose |
|---|---|
| `WILD_CC_FORCE_MOLD` | Set to `1` to skip Wild and link with mold first (silent on stderr when mold succeeds). |
| `CMTY_WILD` | Compatibility alias: set to `0` for the same behavior as `WILD_CC_FORCE_MOLD=1`. |
| `WILD_CC_THREADS` | Positive integer per-link thread cap for Wild (`--thread-count`) and mold (`--threads`). Defaults to `min(nproc, 8)`. |
| `WILD_CC_LOG` | Path to the TSV link log. Defaults to `${XDG_STATE_HOME:-~/.local/state}/wild-cc/links.tsv`. |
| `WILD_CC_CC` | Explicit C compiler driver path or binary name override (primarily for tests). |

## Packaging placeholders

`wild-cc` contains two literal placeholders:

- `@WILD_DIR@` — path to a directory containing `ld` (symlink to the unwrapped Wild executable)
- `@MOLD_DIR@` — path to a directory containing `ld.mold`

Packagers substitute `@WILD_DIR@` and `@MOLD_DIR@` at install time. The environment does not override them.

## Build caches

A cache may key linked outputs (binaries, test harnesses, dylibs, proc macros, build scripts) on the content of the link driver: kache does from 2.3.0 on. The installed file then is part of the key. Every change to it, a comment or a substituted directory included, makes those outputs be built again once; rlib and rmeta units keep their keys, and Cargo itself does not relink an existing target directory. Hosts that are to share linked outputs need a byte-identical installed `wild-cc`.

## TSV log format

Each Rust link appends one tab-separated line to `$WILD_CC_LOG`:

```text
<epoch>	<linked>	<wild_rc>	<mold_rc>	<lld_rc>	<wall_s>	<mode>	<output>
```

- `linked`: `wild`, `mold`, `lld`, or `failed`
- `wild_rc`, `mold_rc`, `lld_rc`: integer exit status of each attempted stage, or `-` if skipped
- `wall_s`: elapsed wall time in seconds (`S.mmm`)
- `mode`: `rsp` when invoked with an `@response-file`, otherwise `args`
- `output`: target path from `-o` (or `?`)

## Release

`wild-cc` is released with `ccmp`: a `ccmp` release (tag `v<version>`) holds, beside the binary, the driver with its placeholders unfilled (`wild-cc-v<version>`) and the real-link test (`test-wild-cc-v<version>.sh`). A change of `wild-cc` is a `ccmp` release. Nothing of it is compiled: a package fetches the two files by version and sha256, fills the placeholders and runs the test against its own linkers.

## Running tests

Offline stub suite (no `wild`, `mold`, or `rustc` required):

```bash
bash wild-cc/wild-cc.test.sh
```

Real-linker suite as CI runs it, on the script of this directory (requires `rustc`, `cc`, `readelf`, the unwrapped `wild`, `mold`, `ld.lld` and `strace` on `PATH`; a missing program or a skipped step fails):

```bash
bash wild-cc/test-wild-cc-links.sh
```

The same suite on an installed driver:

```bash
WILD_CC=/path/to/installed/wild-cc bash wild-cc/test-wild-cc.sh
```
