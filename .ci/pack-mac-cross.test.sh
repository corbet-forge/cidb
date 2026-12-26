#!/usr/bin/env bash
# Two checkouts made under different umasks give the same archive.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
t=$(mktemp -d); trap 'rm -rf "${t:?}"' EXIT
for m in 002 022 077; do
  ( umask "$m"; mkdir -p "$t/$m/mac-cross"; echo data > "$t/$m/mac-cross/file"; printf '#!/bin/sh\n' > "$t/$m/mac-cross/run"; chmod u+x "$t/$m/mac-cross/run"
    bash "$here/pack-mac-cross.sh" "$t/$m" "$t/$m.tar.gz" )
done
cmp "$t/002.tar.gz" "$t/022.tar.gz"
cmp "$t/022.tar.gz" "$t/077.tar.gz"
[ "$(tar -tvzf "$t/022.tar.gz" | awk '$NF == "mac-cross/run" { print $1 }')" = -rwxr-xr-x ] || { echo "pack-mac-cross: the program lost its mode" >&2; exit 1; }
echo "ok   the same archive under umask 002, 022 and 077"
