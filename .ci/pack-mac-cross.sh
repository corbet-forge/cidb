#!/usr/bin/env bash
# pack-mac-cross.sh <tree> <archive>: <tree>/mac-cross as a gzipped tar. Fixed order, owner, time and modes, so the same commit gives the same
# archive whatever the umask of whoever builds it (the modes of the extracted tree follow that umask).
set -euo pipefail
tar --sort=name --owner=0 --group=0 --numeric-owner --mtime=@0 --mode='u+rwX,go+rX,go-w' -C "${1:?tree}" -cf - mac-cross | gzip -n > "${2:?archive}"
