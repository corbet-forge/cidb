# Global build jobserver for every cmtymeet lane. Source it (build-env.sh does).
# One GNU-make-style jobserver (named FIFO holding N one-byte tokens) shared by ALL cargo/rustc runs, so total
# compile parallelism stays near the cap however many lanes build: before, each lane ran CARGO_BUILD_JOBS 6-12 on its own.
#   main pool 26 tokens (every cargo also owns one implicit token: real maximum = 26 + running cargos); a separate
#   background pool of 4 tokens, so background runs never take tokens from critical/normal runs.
#   CMTY_NO_JOBSERVER=1  opt out (cargo uses its own -j again).
# The FIFOs live in $XDG_RUNTIME_DIR and are held open by the user service cmty-jobserver (cmty-jobserverd; a FIFO's
# tokens vanish when nobody has it open). Tokens held by a killed cargo are lost; the daemon refills the pools once the
# machine has been idle for 30 s. Pool sizes come from the daemon's environment (CMTY_JOBS / CMTY_JOBS_BG in its unit).
# RUST_TEST_THREADS defaults to 4 (otherwise one thread per core per test binary: 7 lanes x 32 threads); override per run.
if [ -z "${CMTY_NO_JOBSERVER:-}" ]; then
    export RUST_TEST_THREADS="${RUST_TEST_THREADS:-4}"
    _cmty_js="${XDG_RUNTIME_DIR:-/run/user/$(id -u)}/cmty-jobserver"
    [ "${CMTY_PRIORITY:-normal}" = background ] && _cmty_js="$_cmty_js-bg"
    if [ ! -p "$_cmty_js" ]; then
        systemctl --user start cmty-jobserver.service 2>/dev/null && sleep 1
    fi
    if [ -p "$_cmty_js" ]; then
        export MAKEFLAGS="--jobserver-auth=fifo:$_cmty_js"
        export CARGO_MAKEFLAGS="$MAKEFLAGS"
    fi
    unset _cmty_js
fi
