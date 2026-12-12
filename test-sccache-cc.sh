#!/usr/bin/env bash
# Regression for wrap/sccache, the CC/CXX of build scripts (tooling16; hermetic: stub sccache, stub systemctl, private port).
# `CC="sccache cc"` of a build script bypassed the port check of sccache-wrap, so with the server down the client started a server of
# its own inside the lane's bounded scope. wrap/sccache must: exec the real sccache when the port answers; start the UNIT (never a
# bare server) when it does not; and fail without calling sccache when the unit cannot be started.
set -eu
T=$(mktemp -d); pids=""
trap 'for p in $pids $(cat "${T:?}/stubpids" 2>/dev/null); do kill "$p" 2>/dev/null || true; done; rm -rf "${T:?}"' EXIT
mkdir -p "$T/.cargo/bin" "$T/bin"
printf '#!/bin/sh\necho "$*" >> "$HOME/sccache-calls"\n' > "$T/.cargo/bin/sccache"; chmod +x "$T/.cargo/bin/sccache"
W="$(dirname "$(readlink -f "$0")")/wrap/sccache"
PORT=$(python3 -I -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1])')
export SCCACHE_SERVER_PORT=$PORT XDG_RUNTIME_DIR=$T CMTY_SCCACHE_UP_WAIT=4
LISTEN='import socket,sys
s=socket.socket(); s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1); s.bind(("127.0.0.1", int(sys.argv[1]))); s.listen(64)
conns=[]
while True: conns.append(s.accept()[0])'
cat > "$T/bin/systemctl" <<STUB
#!/bin/bash
echo "\$*" >> "$T/systemctl-calls"
case "\$*" in
    *" start "*) [ "\$(cat "$T/mode")" = ok ] || { echo "Unit sccache.service not found." >&2; exit 5; }
                 timeout 20 python3 -I -c '$LISTEN' "$PORT" >/dev/null 2>&1 &
                 echo \$! >> "$T/stubpids"; sleep 0.5 ;;
    *"show"*) echo inactive ;;
esac
STUB
chmod +x "$T/bin/systemctl"; export PATH="$T/bin:$PATH"
# 1. the port answers: sccache runs with the compiler arguments, no unit is started
timeout 20 python3 -I -c "$LISTEN" "$PORT" & pids="$pids $!"; sleep 0.5
: > "$T/systemctl-calls"; : > "$T/sccache-calls"
HOME=$T "$W" cc -c x.c -o x.o
[ "$(cat "$T/sccache-calls")" = "cc -c x.c -o x.o" ] || { echo "FAIL: arguments not passed to sccache: $(cat "$T/sccache-calls")"; exit 1; }
[ ! -s "$T/systemctl-calls" ] || { echo "FAIL: a unit was started although the port answered"; exit 1; }
echo "PASS: port answers -> exec sccache cc ..."
kill $pids 2>/dev/null || true; pids=""; sleep 0.5
# 2. the port is dead, the unit starts: the unit is started (never a bare server), then sccache runs
echo ok > "$T/mode"; : > "$T/systemctl-calls"; : > "$T/sccache-calls"
HOME=$T "$W" c++ -c y.cc
grep -q -- '--user start sccache.service' "$T/systemctl-calls" || { echo "FAIL: the unit was not started:"; cat "$T/systemctl-calls"; exit 1; }
[ "$(cat "$T/sccache-calls")" = "c++ -c y.cc" ] || { echo "FAIL: sccache not run after the unit start"; exit 1; }
echo "PASS: port dead -> unit started, then sccache c++ ..."
# 3. the port is dead and the unit cannot start: fail loudly, sccache is never called (it would start a server of its own)
for p in $(cat "$T/stubpids"); do kill "$p" 2>/dev/null || true; done; : > "$T/stubpids"; sleep 0.5
echo fail > "$T/mode"; : > "$T/sccache-calls"
if HOME=$T "$W" cc -c z.c 2>"$T/err"; then echo "FAIL: succeeded without a server"; exit 1; fi
[ ! -s "$T/sccache-calls" ] || { echo "FAIL: sccache was called without a server"; exit 1; }
grep -q 'failed to start the sccache server' "$T/err" || { echo "FAIL: no clear message:"; cat "$T/err"; exit 1; }
echo "PASS: port dead, unit fails -> fails with a message, sccache not called"
echo PASS
