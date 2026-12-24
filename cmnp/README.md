# cmnp

moon + proto adapter for ccid. Not an official moonrepo product.

## Role

ccid is the stable layer. cmnp is the active execution layer behind it: ccid
hands it the checks to run, cmnp runs them with [moon](https://moonrepo.dev)
(task graph, input-hash caching, remote cache) and pins toolchains with
[proto](https://moonrepo.dev/proto). Repositories never call moon directly;
they declare their checks in the repo manifest, and ccid policy decides which
run where. Checks are defined once, there and in that policy, never in cmnp.

cdgr is the dormant sibling adapter built on Dagger.

## Crate

`cmnp` is a Rust library (this repo). `ccid cached` calls
`cmnp::executor::execute` with its validated check declarations; ccid owns the
manifest and check definitions, cmnp owns how moon runs them:

- `executor::Check` — check declaration, field-for-field compatible with ccid's
  manifest check (the tool identity hashes the whole declaration).
- `executor::Request` — validated run: repository, moon project, checks,
  selection, tool name/revision and environment.
- `executor::execute` — probe tool identities, generate `.moon/workspace.yml`
  and `moon.yml`, run moon, return results and receipts.
- `executor::validate_selection`, `project_id`, `remote_cache` — shared by
  ccid's `cached` command so validation lives in exactly one place.

There is no `cmnp` binary: repositories keep calling `ccid cached`.

## Layout

| Path | Content |
|---|---|
| `templates/.moon/workspace.yml` | Workspace config with the remote cache placeholder `grpc://<bazel-remote>:9092` |
| `templates/go/moon.yml` | Go project tasks: test, vet, build, with inputs and declared outputs |
| `templates/rust/moon.yml` | Rust project tasks: test, clippy, build, with inputs and declared outputs |
| `templates/.prototools` | Toolchain pins (proto) |

## Which checks are cached

Deterministic checks (format, lint, build, unit tests, docs) are pure by default:
no `cache_pure` declaration, `cache_inputs` or `cache_tools` is needed. The result
is stored under one content key made of the source tree (tracked and untracked
files, default `**/*`), the dependency lock, the check declaration (command,
features, packages, flags, toolchain), the semantic environment (compiler flags,
target, linker, locale, `cache_env`), the platform, and the tool identity:
executables and Nix runtime closures, the version probes of the check kind
(`rustc -vV`, `cargo --version`, `node`, the package manager, `nix`), the cargo
configuration the runner supplies through `CARGO_HOME`, for a `cargo` check on
a mutable toolchain (rustup or system, a sysroot outside `/nix/store`) also
`rustc -vV`, `cargo -vV`, the toolchain name, the installed components and
targets, the content of the compiler driver library and a digest of the listing of
the toolchain's own files (all of `lib/rustlib`, the compiler's libraries in
`lib/`, the toolchain's programs in `bin/`; never the rest of a shared prefix
such as `/usr`) with path, size, modification time and link target, so that any
change of the toolchain changes the key and an unreadable part runs the check
uncached with the reason. The modification times are kept on purpose: runners
that share one toolchain installation share its keys, while two separate
installations of the same release do not; a wrong hit is a false green, a
missed share costs one run. Known limit: a standard-library file changed in
place at the same size and modification time (a standard library, `libLLVM`, a
codegen backend), while both version reports and the driver library stay the
same, keeps the key. And, for a `commands`
check without `cache_tools`, the executables it names plus the directories on
`PATH` (store paths for Nix, a listing digest of name, size and link target for mutable directories) and the reported versions of the common toolchains found on `PATH` (`rustc`, `cargo`, `node`, `npm`, `pnpm`, `bun`, `deno`, `python3`, `uv`, `go`, `git`, `nix`), which shims and proxies hide from a listing. Every cached run prints a `cache-key` event with the digest of each key component and a short digest per environment variable (never a value): when an unchanged check misses, compare two runs' events to see which input moved. No path,
URL, commit, branch or run number is part of the key.

A check opts out explicitly with `cache_pure = false` (or `cache = false`) when its
result depends on the network or the clock: advisory databases, fetching
integration scenarios, Tor, wall-clock assertions. Obvious cases are recognised
without a declaration and run uncached with the reason in the bypass receipt: a
command or a first-level script that uses `ssh`, `cargo deny` or `cargo audit`,
`npm audit`, `git fetch`/`clone`/`pull`/`push`/`ls-remote`, `nix flake update`,
`date`, a downloader (`curl`, `wget`) without a checksum verification, reads run
metadata (`CI_COMMIT_*`, `CI_JOB_*`, `CI_PIPELINE_*`, `CROW_*`, the repository URL),
reads a credential variable, or reads commit provenance (`git log`, `git describe`,
`git rev-parse HEAD`). `cache_pure = true` overrides that recognition. A custom `commands` check keeps seeing the runner's toolchain environment as it would
uncached (everything inherited except per-run state, credentials and plumbing), and that
environment is part of the key; typed kinds see only their declared environment. Cached work
sees only its keyed environment; a default-cached check that fails prints a
`cache-hint` event naming `cache_env` and the opt-outs. Whatever cannot be keyed (missing tool, unreadable lock, moon or
storage unavailable, ledger refusal) degrades to an ordinary uncached run; it never
fails the job.

## Status

| Item | State |
|---|---|
| Stage | pilot |
| Org | `corbet-foss`, mirrored on Forgejo, GitHub, GitLab, Bitbucket |
| Remote cache | bazel-remote on `<cache host>/cache/bazel-remote` (planned); the address in the template is a placeholder |
| Toolchain pins | Placeholders; policy "current stable Rust without exact pins" is still to be reconciled with proto lockfiles |

## Licence

LGPL-3.0-only WITH LGPL-3.0-linking-exception. The full text is in the letter's `LICENSE` and `LICENSES/` (see the root `REUSE.toml`).

## Runner notes (from the dotkeeper pilot)

- Persist only `.moon/cache/hashes` and `.moon/cache/outputs` between runs; the rest of `.moon/cache` holds absolute checkout paths and breaks the next run.
- Put `$PROTO_HOME/bin` on PATH (not the proto shims); `git` must be on PATH for `proto install`.
- Since moon 2.6.0 the hash manifests live in moon's own blob store, so the shared `hashes` directory stays empty. That is harmless today: a result is restored from the `outputs` archive alone, which the probe checks. A moon without those archives fails the probe.
- Prune `.moon/cache/outputs` periodically (`moon clean --lifetime`).
- An unreachable remote cache costs a 30 s connect timeout per task, then moon continues without it.
