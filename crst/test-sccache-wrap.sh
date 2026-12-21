#!/usr/bin/env bash
# Regressions for sccache-wrap (and sccache-up behind it); hermetic: stub sccache, stub systemctl, private loopback port.
#  1. the OUT_DIR given to rustc must stay readable after the lane's own target dir is deleted, and a second lane must not
#     alter or dangle it (seen on the bigdecimal crate, default_precision.rs);
#  2. the wrapper never lets sccache auto-start a server: with the port answering it just execs sccache;
#     with the port dead it starts the UNIT (never a bare server) and waits; when that fails it fails with a clear message and
#     does not call sccache at all.
set -eu
T=$(mktemp -d); pids=""
trap 'for p in $pids $(cat "${T:?}/stubpids" 2>/dev/null); do kill "$p" 2>/dev/null || true; done; rm -rf "${T:?}"' EXIT
export CRST_SCRATCH="$T/scratch"
mkdir -p "$T/.cargo/bin" "$T/scratch/sccache-cwd" "$T/bin"
printf '#!/bin/sh\necho "$OUT_DIR" > "$HOME/seen"\necho "$*" >> "$HOME/sccache-calls"\n' > "$T/.cargo/bin/sccache"; chmod +x "$T/.cargo/bin/sccache"
W="$(dirname "$(readlink -f "$0")")/sccache-wrap"
free_port() { python3 -I -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1])'; }
PORT=$(free_port)
export SCCACHE_SERVER_PORT=$PORT XDG_RUNTIME_DIR=$T CMTY_SCCACHE_UP_WAIT=4
# listen <seconds>: accept connections on the test port (never reads), as a live sccache server does for a client.
listen() {
    timeout "$1" python3 -I -c 'import socket,sys,time
s=socket.socket(); s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1); s.bind(("127.0.0.1", int(sys.argv[1]))); s.listen(64)
conns=[]
while True: conns.append(s.accept()[0])' "$PORT" &
    pids="$pids $!"; LISTENER=$!
    for _ in $(seq 1 50); do : 2>/dev/null 9<>"/dev/tcp/127.0.0.1/$PORT" && return 0; sleep 0.1; done; echo "FAIL: test listener did not start"; exit 1
}
# Stub systemctl: `--user start <unit>` either brings a listener up (mode ok) or fails (mode fail); all calls are logged.
cat > "$T/bin/systemctl" <<STUB
#!/bin/bash
echo "\$*" >> "$T/systemctl-calls"
case "\$*" in
    *" start "*) [ "\$(cat "$T/mode")" = ok ] || { echo "Unit sccache.service not found." >&2; exit 5; }
                 timeout 20 python3 -I -c 'import socket,sys
s=socket.socket(); s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1); s.bind(("127.0.0.1", int(sys.argv[1]))); s.listen(64)
conns=[]
while True: conns.append(s.accept()[0])' "$PORT" >/dev/null 2>&1 &
                 echo \$! >> "$T/stubpids"; sleep 0.5 ;;
    *"show"*) echo inactive ;;
esac
STUB
chmod +x "$T/bin/systemctl"
export PATH="$T/bin:$PATH"
: > "$T/systemctl-calls"; : > "$T/sccache-calls"; echo ok > "$T/mode"

# 1. lane-independent OUT_DIR (port answering)
listen 40
for lane in a b; do
    o="$T/lane$lane/debug/build/pkg-1234/out"; mkdir -p "$o"; echo same > "$o/gen.rs"
    HOME=$T OUT_DIR=$o "$W" rustc
    seen=$(cat "$T/seen")
    [ "$lane" = a ] && first=$seen
    [ "$seen" = "$first" ] || { echo "FAIL: key differs between lanes"; exit 1; }
    [ -f "$seen/gen.rs" ] || { echo "FAIL: unreadable"; exit 1; }
    rm -rf "$T/lane$lane"
    [ -f "$seen/gen.rs" ] || { echo "FAIL: dangles after lane cleanup"; exit 1; }
done
[ ! -s "$T/systemctl-calls" ] || { echo "FAIL: systemctl was called although the port answered"; exit 1; }
echo "PASS: key stays lane-independent; port answering -> no systemctl"

# 2. port dead, unit starts: the wrapper starts the UNIT and then runs sccache
kill "$LISTENER"; wait "$LISTENER" 2>/dev/null || true
if : 2>/dev/null 9<>"/dev/tcp/127.0.0.1/$PORT"; then echo "FAIL: test port still answers"; exit 1; fi
: > "$T/sccache-calls"
HOME=$T "$W" rustc -vV 2>"$T/err"
grep -q -- '--user start sccache.service' "$T/systemctl-calls" || { echo "FAIL: the unit was not started"; exit 1; }
[ "$(wc -l < "$T/sccache-calls")" = 1 ] || { echo "FAIL: sccache not run exactly once after the unit start"; exit 1; }
grep -q -- '--start-server' "$T/sccache-calls" && { echo "FAIL: a bare server was started"; exit 1; }
echo "PASS: dead port -> unit started, then sccache runs"

# 3. port dead, unit cannot start: clear message, exit non-zero, sccache never called
: > "$T/sccache-calls"; : > "$T/systemctl-calls"; echo fail > "$T/mode"
# the listener the stub started in case 2 is still up (20 s): use another port
PORT=$(free_port); export SCCACHE_SERVER_PORT=$PORT
if HOME=$T "$W" rustc -vV 2>"$T/err"; then echo "FAIL: wrapper succeeded with no server and no unit"; exit 1; fi
grep -q 'failed to start the sccache server' "$T/err" || { echo "FAIL: no clear message:"; cat "$T/err"; exit 1; }
[ ! -s "$T/sccache-calls" ] || { echo "FAIL: sccache was called although the server is down"; exit 1; }
echo "PASS: dead port, unit fails -> clear error, no sccache call"
# 4. many clients meet the dead port at once: exactly one start of the unit (the lock serialises them)
PORT=$(free_port); export SCCACHE_SERVER_PORT=$PORT
cat > "$T/bin/systemctl" <<STUB
#!/bin/bash
echo "\$*" >> "$T/systemctl-calls"
case "\$*" in
    *" start "*) timeout 20 python3 -I -c 'import socket,sys
s=socket.socket(); s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1); s.bind(("127.0.0.1", int(sys.argv[1]))); s.listen(64)
conns=[]
while True: conns.append(s.accept()[0])' "$PORT" >/dev/null 2>&1 &
                 echo \$! >> "$T/stubpids"; sleep 0.5 ;;
    *"show"*) echo inactive ;;
esac
STUB
: > "$T/systemctl-calls"; : > "$T/sccache-calls"
for i in 1 2 3 4 5 6 7 8; do HOME=$T "$W" rustc -vV 2>/dev/null & done; wait
[ "$(grep -c -- ' start ' "$T/systemctl-calls")" = 1 ] || { echo "FAIL: not exactly one unit start:"; cat "$T/systemctl-calls"; exit 1; }
[ "$(wc -l < "$T/sccache-calls")" = 8 ] || { echo "FAIL: not all 8 clients reached sccache"; exit 1; }
echo "PASS: 8 concurrent clients, one unit start"
# 5. a oneshot-era unit "active (exited)" with its server dead: `start` is a no-op, so sccache-up must restart it
PORT=$(free_port); export SCCACHE_SERVER_PORT=$PORT
cat > "$T/bin/systemctl" <<STUB
#!/bin/bash
echo "\$*" >> "$T/systemctl-calls"
case "\$*" in
    *" restart "*) timeout 20 python3 -I -c 'import socket,sys
s=socket.socket(); s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1); s.bind(("127.0.0.1", int(sys.argv[1]))); s.listen(64)
conns=[]
while True: conns.append(s.accept()[0])' "$PORT" >/dev/null 2>&1 &
                 echo \$! >> "$T/stubpids"; sleep 0.5 ;;
    *"show"*) echo active ;;
esac
STUB
: > "$T/systemctl-calls"; : > "$T/sccache-calls"
HOME=$T "$W" rustc -vV 2>/dev/null
grep -q -- '--user restart sccache.service' "$T/systemctl-calls" || { echo "FAIL: no restart of an active unit with a dead server:"; cat "$T/systemctl-calls"; exit 1; }
[ "$(wc -l < "$T/sccache-calls")" = 1 ] || { echo "FAIL: sccache not run after the restart"; exit 1; }
echo "PASS: active unit, dead server -> restart"
echo PASS
