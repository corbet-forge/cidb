# cidb

<!-- ccid:security:begin (rendered by ccid render; do not edit by hand) -->
**Security and dependencies:** watched by Renovate (with OSV vulnerability alerts); an update is merged only when its tests pass. See the [security policy](SECURITY.md).
<!-- ccid:security:end -->

The build letter of the forge family `cid`: compile and cross-compile, one build environment, one cache budget.

The packages of this letter are the members of one Cargo workspace, each in a directory of its own, except `crst`, `cdgr`, `wild-cc` and `mac-cross`, which are directories without a crate.

| Package | Kind | What | Where |
|---|---|---|---|
| `ccmp` | library and binary | One target table and one tool for compiling and cross-compiling Rust projects | [`ccmp/`](ccmp/README.md) (continued from the former repository `corbet-forge/ccmp`, whose history is part of this one) |
| `cmnp` | library | The moon and proto adapter behind `ccid cached`: runs the declared checks of a repository with moon | [`cmnp/`](cmnp/README.md) (continued from the former repository `corbet-forge/cmnp`, whose history is part of this one) |
| `cdgr` | Dagger module (Go) | The Dagger adapter for ccid: an execution layer beside moon; Dagger is kept and supported | [`cdgr/`](cdgr/README.md) (continued from the former repository `corbet-libre/cdgr`, whose history is part of this one) |
| `crst` | shell and Python tools | The general Rust build environment: one shared compiler cache, one job budget and one credential-sandbox entry for parallel build lanes, with the cost of every command measured | [`crst/`](crst/README.md) (continued from the former repository `corbet-forge/crst`, whose history is part of this one) |
| `mac-cross` | Python and shell | macOS artifacts of a Rust repository, built, joined and ad-hoc signed on Linux | [`mac-cross/`](mac-cross/README.md) |
| `wild-cc` | shell script | The Rust link driver of the build environment: Wild first, mold when Wild cannot link, rustc's own link last | [`wild-cc/`](wild-cc/README.md) |

Each package keeps its own licence files in its directory. CI is declared once, in `.ci/ccid.toml`.

## Licence

LGPL-3.0-only WITH LGPL-3.0-linking-exception (see `LICENSE` and `LICENSES/`).
