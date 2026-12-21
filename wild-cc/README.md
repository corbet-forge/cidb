# wild-cc

A three-stage Rust link driver for `x86_64-unknown-linux-gnu`:

1. **Wild** (`-B <wild_dir> -Wl,--thread-count=<N>`)
2. **mold** (`-B <mold_dir> -fuse-ld=mold -Wl,--threads=<N>`) when Wild exits non-zero
3. **rustc's own link** (original arguments unchanged, e.g. bundled `rust-lld`) when both Wild and mold exit non-zero

Compile-only invocations (`-c`, `-S`, `-E`, `-M`, `-MM`, `-fsyntax-only`, or links without `-nodefaultlibs` + `-o`) and compiler queries (`--version`, `-print-file-name=*`, `-print-search-dirs`, `-###`) pass directly to the environment's C compiler driver (`CC` when it names a single compiler executable, otherwise `cc` on `PATH`). Linker discovery queries (`-print-prog-name=ld|ld.lld|ld.wild`) answer with the active primary linker so build caches key on the linker that actually runs.

## Environment variables

| Variable | Purpose |
|---|---|
| `WILD_CC_WILD_DIR` | Directory containing the unwrapped Wild binary named `ld` (defaults to the `@WILD_DIR@` placeholder). |
| `WILD_CC_MOLD_DIR` | Directory containing `ld.mold` (defaults to the `@MOLD_DIR@` placeholder). |
| `WILD_CC_FORCE_MOLD` | Set to `1` to skip Wild and link with mold first (silent on stderr when mold succeeds). |
| `CMTY_WILD` | Compatibility alias: set to `0` for the same behavior as `WILD_CC_FORCE_MOLD=1`. |
| `WILD_CC_THREADS` | Positive integer per-link thread cap for Wild (`--thread-count`) and mold (`--threads`). Defaults to `min(nproc, 8)`. |
| `WILD_CC_LOG` | Path to the TSV link log. Defaults to `${XDG_STATE_HOME:-~/.local/state}/wild-cc/links.tsv`. |
| `WILD_CC_CC` | Explicit C compiler driver path or binary name override (primarily for tests). |

## Packaging placeholders

`wild-cc` contains two literal placeholders:

- `@WILD_DIR@` — path to a directory containing `ld` (symlink to the unwrapped Wild executable)
- `@MOLD_DIR@` — path to a directory containing `ld.mold`

Packagers substitute `@WILD_DIR@` and `@MOLD_DIR@` at install time while keeping runtime `WILD_CC_WILD_DIR` / `WILD_CC_MOLD_DIR` overrides working.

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

## Running tests

Offline stub suite (no `wild`, `mold`, or `rustc` required):

```bash
bash wild-cc/wild-cc.test.sh
```

Real-linker integration suite (requires `rustc`, `cc`, `readelf`, `wild`, and `mold`):

```bash
WILD_CC=/path/to/installed/wild-cc bash wild-cc/test-wild-cc.sh
```
