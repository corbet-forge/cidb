# cidb

<!-- ccid:security:begin (rendered by ccid render; do not edit by hand) -->
**Security and dependencies:** watched by Renovate (with OSV vulnerability alerts); an update is merged only when its tests pass. See the [security policy](SECURITY.md).
<!-- ccid:security:end -->

The build letter of the forge family `cid`: compile and cross-compile, one build environment, one cache budget.

The packages of this letter are the members of one Cargo workspace, each in a directory of its own.

| Package | Kind | What | Where |
|---|---|---|---|
| `ccmp` | library and binary | One target table and one tool for compiling and cross-compiling Rust projects | [`ccmp/`](ccmp/README.md) (continued from the former repository `corbet-forge/ccmp`, whose history is part of this one) |

Each package keeps its own licence files in its directory. CI is declared once, in `.ci/ccid.toml`.

## Licence

LGPL-3.0-only WITH LGPL-3.0-linking-exception (see `LICENSE` and `LICENSES/`).
