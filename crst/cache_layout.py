#!/usr/bin/env python3
"""cache_layout: where the cmtymeet lane tooling keeps its build outputs (MO1 for main). PREPARED, NOT ACTIVE.

The rule: build caches belong in a cache area (<cache root>/<kind>), not in $CRST_SCRATCH. The host provides the tree
inside the machine as /caches. Two layouts, one source of truth for every consumer
(cbuild, lane-new, target-seed, lane-cleanup.sh and the journey runner scripts):

  scratch (ACTIVE, today's paths)            caches (prepared)
  $CRST_SCRATCH/<lane>/target              /caches/cargo/targets/cmeet-<sha256(git.corbet.ch/cmtymeet/cmeet)>-<lane>/target
  $CRST_SCRATCH/<lane>/target-<x>          the same directory, target-<x> (xtask's with_file_name siblings stay siblings)
  $CRST_SCRATCH/<lane>/tmp                 /caches/workspaces/$CRST_HOST_NAME/<lane>/tmp
  $CRST_SCRATCH/smoke/runs/<run>           /caches/workspaces/$CRST_HOST_NAME/smoke/runs/<run>   (state, logs, TMPDIR of a run)
  <run>/bin                                   /caches/cargo/targets/cmeet-<digest>-smoke-bin/<run>
  $CRST_SCRATCH/jbot/binstore              /caches/cargo/targets/cmeet-<digest>-jbot/binstore

The digest is ccid's canonical Cargo target namespace (ccid src/cache.rs target_directory: <CARGO_HOME>/targets/<repo>-<sha256 of
the forge identity "host/org/repo">), with a lane suffix. ONE DATASET PER CLONE FAMILY: everything that is reflink-copied among
itself (lane targets, target-seed, smoke targets, the run binaries, the binstore) sits below /caches/cargo (<cache root>/cargo);
a clone across datasets fails with EXDEV and would turn every copy into a full one. Logs, STATE and the lane workspaces (ws, git
work) stay in $CRST_SCRATCH. sccache is NOT moved here: it moves to <cache root>/sccache separately.

Activation: set LAYOUT below to "caches" in the commit that follows cmeet's xtask change (xtask must build lane targets below
CMTY_LANE_BUILD_DIR, a request to that workspace). CMTY_CACHE_LAYOUT overrides it for tests only.

usage: cache_layout.py layout | lane-dir <lane> | target <lane> | tmp <lane> | smoke-runs | smoke-bin <run> | smoke-bin-root
                       | binstore | seed-glob <name>
"""
import hashlib, os, re, sys

LAYOUT = "scratch"  # "caches" activates the prepared layout (after cmeet's xtask honours CMTY_LANE_BUILD_DIR)
IDENTITY = "git.corbet.ch/cmtymeet/cmeet"  # the lane workspace root's repository (ws/cmeet origin), ccid form host/org/repo
CACHES = "/caches"


def layout():
    v = os.environ.get("CMTY_CACHE_LAYOUT") or LAYOUT
    if v not in ("scratch", "caches"):
        raise SystemExit(f"cache_layout: unknown layout {v!r}")
    return v


def scratch():
    # CRST_SCRATCH, as cbuild, target-seed and the other tools compute it.
    return os.environ.get("CRST_SCRATCH") or os.path.expanduser("~/.local/state/crst")


def host():
    # The name of this machine's directory below <caches>/workspaces (setting CRST_HOST_NAME).
    return os.environ.get("CRST_HOST_NAME") or "host"


def caches():
    return os.environ.get("CMTY_CACHES_ROOT") or CACHES  # tests only


def lane_name(lane):
    """In the caches layout a lane name becomes one path component below a shared root, so it is checked; the scratch layout
    keeps today's behaviour exactly (any name, joined as before)."""
    if layout() == "caches" and (not lane or lane in (".", "..") or not re.fullmatch(r"[A-Za-z0-9_.@+-]+", lane)):
        raise SystemExit(f"cache_layout: bad lane name {lane!r}")
    return lane


def prefix():
    digest = hashlib.sha256(IDENTITY.encode()).hexdigest()
    return f"{IDENTITY.rsplit('/', 1)[-1]}-{digest}"


def targets_root():
    return os.path.join(caches(), "cargo", "targets")


def lane_dir(lane):
    """The directory that holds a lane's cargo target directories (target, target-own, target-test-s<fnv>, ...)."""
    lane = lane_name(lane)
    if layout() == "caches":
        return os.path.join(targets_root(), f"{prefix()}-{lane}")
    return os.path.join(scratch(), lane)


def target(lane):
    return os.path.join(lane_dir(lane), "target")


def tmp(lane):
    lane = lane_name(lane)
    if layout() == "caches":
        return os.path.join(caches(), "workspaces", host(), lane, "tmp")
    return os.path.join(scratch(), lane, "tmp")


def smoke_runs(smoke_dir=None):
    if layout() == "caches":
        return os.path.join(caches(), "workspaces", host(), "smoke", "runs")
    return os.path.join(smoke_dir or os.path.join(scratch(), "smoke"), "runs")


def smoke_bin_root():
    return os.path.join(targets_root(), f"{prefix()}-smoke-bin") if layout() == "caches" else ""


def smoke_bin(run):
    """STACK_BIN of one smoke run; in the scratch layout the caller keeps <run>/bin."""
    if layout() == "caches":
        return os.path.join(smoke_bin_root(), os.path.basename(run.rstrip("/")))
    return os.path.join(run, "bin")


def binstore():
    if layout() == "caches":
        return os.path.join(targets_root(), f"{prefix()}-jbot", "binstore")
    return os.path.join(scratch(), "jbot", "binstore")


def seed_glob(name):
    """The glob of other lanes' target directories called <name> (target-seed's candidates)."""
    if layout() == "caches":
        return os.path.join(targets_root(), f"{prefix()}-*", name)
    return os.path.join(scratch(), "*", name)


def main(argv):
    if not argv:
        raise SystemExit(__doc__)
    q, a = argv[0], argv[1:]
    one = {"lane-dir": lane_dir, "target": target, "tmp": tmp, "smoke-bin": smoke_bin, "seed-glob": seed_glob}
    zero = {"layout": layout, "smoke-runs": smoke_runs, "smoke-bin-root": smoke_bin_root, "binstore": binstore}
    if q in one and len(a) == 1:
        print(one[q](a[0]))
    elif q == "smoke-runs" and len(a) == 1:
        print(smoke_runs(a[0]))
    elif q in zero and not a:
        print(zero[q]())
    else:
        raise SystemExit(__doc__)


if __name__ == "__main__":
    main(sys.argv[1:])
