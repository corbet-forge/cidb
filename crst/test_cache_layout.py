#!/usr/bin/env python3
"""cache_layout.py (prepared and NOT active): one source of truth for where lane build outputs live.

  1  inactive: LAYOUT is "scratch", and every query answers exactly today's path
  2  the prepared layout: lane directories below /caches/cargo/targets/<repo>-<sha256(host/org/repo)>-<lane> (ccid's namespace with a
     lane suffix), TMPDIRs and smoke runs below /caches/workspaces/buildhost, run binaries and the binstore beside the targets
  3  one dataset per clone family: every reflink source and destination of the caches layout is below /caches/cargo
  4  lane names are checked only in the caches layout (today's behaviour stays exactly as it was)
  5  target-seed maps a caches-layout target back to the lane's scratch manifest, and never offers a scratch candidate there
  6  wiring: cbuild and lane-new ask cache_layout"""
import hashlib, importlib.machinery, importlib.util, os, subprocess, sys, unittest
from unittest import mock

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import cache_layout as cl

HOME = os.path.expanduser("~")
S = "/work/crst/scratch"  # an invented scratch root; the tools read it from CRST_SCRATCH
os.environ["CRST_SCRATCH"] = S
os.environ["CRST_HOST_NAME"] = "buildhost"
DIGEST = hashlib.sha256(b"git.corbet.ch/cmtymeet/cmeet").hexdigest()
PRE = f"/caches/cargo/targets/cmeet-{DIGEST}"


def read(p):
    with open(p) as f:
        return f.read()


def run(*args, layout=None):
    env = dict(os.environ)
    env.pop("CMTY_CACHE_LAYOUT", None)
    if layout:
        env["CMTY_CACHE_LAYOUT"] = layout
    return subprocess.run([sys.executable, "-I", os.path.join(HERE, "cache_layout.py"), *args], env=env,
                          capture_output=True, text=True)


class Layout(unittest.TestCase):
    def test_inactive_today(self):
        self.assertEqual(cl.LAYOUT, "scratch")
        self.assertEqual(run("layout").stdout.strip(), "scratch")
        want = {
            ("lane-dir", "mut111"): f"{S}/mut111",
            ("target", "mut111"): f"{S}/mut111/target",
            ("tmp", "mut111"): f"{S}/mut111/tmp",
            ("target", "smoke-opusB"): f"{S}/smoke-opusB/target",
            ("smoke-runs",): f"{S}/smoke/runs",
            ("smoke-runs", "/x/smoke"): "/x/smoke/runs",
            ("smoke-bin", "/x/smoke/runs/20261105-010101-1"): "/x/smoke/runs/20261105-010101-1/bin",
            ("smoke-bin-root",): "",
            ("binstore",): f"{S}/jbot/binstore",
            ("seed-glob", "target-test"): f"{S}/*/target-test",
        }
        for q, w in want.items():
            self.assertEqual(run(*q).stdout.strip(), w, q)

    def test_prepared_layout(self):
        want = {
            ("lane-dir", "mut111"): f"{PRE}-mut111",
            ("target", "mut111"): f"{PRE}-mut111/target",
            ("target", "jbot"): f"{PRE}-jbot/target",
            ("tmp", "mut111"): "/caches/workspaces/buildhost/mut111/tmp",
            ("smoke-runs",): "/caches/workspaces/buildhost/smoke/runs",
            ("smoke-bin", "/caches/workspaces/buildhost/smoke/runs/20261105-010101-1"): f"{PRE}-smoke-bin/20261105-010101-1",
            ("smoke-bin-root",): f"{PRE}-smoke-bin",
            ("binstore",): f"{PRE}-jbot/binstore",
            ("seed-glob", "target"): f"{PRE}-*/target",
        }
        for q, w in want.items():
            r = run(*q, layout="caches")
            self.assertEqual(r.returncode, 0, (q, r.stderr))
            self.assertEqual(r.stdout.strip(), w, q)

    def test_clone_family_one_dataset(self):
        for q in (("target", "a"), ("smoke-bin", "/r/20261105-010101-1"), ("binstore",), ("seed-glob", "target")):
            self.assertTrue(run(*q, layout="caches").stdout.startswith("/caches/cargo/"), q)

    def test_lane_names(self):
        self.assertEqual(run("target", "a b", layout=None).stdout.strip(), f"{S}/a b/target")  # today: as before
        for bad in ("..", "a/b", "a b", ""):
            self.assertNotEqual(run("target", bad, layout="caches").returncode, 0, bad)
        self.assertNotEqual(run("layout", layout="bogus").returncode, 0)

    def test_digest_is_ccid_namespace(self):
        with mock.patch.dict(os.environ, {"CMTY_CACHE_LAYOUT": "caches"}):
            self.assertEqual(cl.prefix(), f"cmeet-{DIGEST}")

    def test_target_seed_maps_back(self):
        loader = importlib.machinery.SourceFileLoader("target_seed", os.path.join(HERE, "target-seed"))
        spec = importlib.util.spec_from_loader("target_seed", loader)
        ts = importlib.util.module_from_spec(spec)
        loader.exec_module(ts)
        with mock.patch.dict(os.environ, {"CMTY_CACHE_LAYOUT": "caches"}):
            self.assertEqual(ts.lane_of(f"{PRE}-mut111/target"), f"{S}/mut111")
            self.assertEqual(ts.lane_of("/elsewhere/x/target"), "/elsewhere/x")
        with mock.patch.dict(os.environ, {"CMTY_CACHE_LAYOUT": "scratch"}):
            self.assertEqual(ts.lane_of(f"{S}/mut111/target"), f"{S}/mut111")
        src = read(os.path.join(HERE, "target-seed"))
        self.assertIn('if name == "target" and cache_layout.layout() == "scratch"', src)
        self.assertIn("glob.glob(cache_layout.seed_glob(name))", src)

    def test_wiring(self):
        cb = read(os.path.join(HERE, "cbuild"))
        self.assertIn('cache_layout.py" lane-dir "$lane"', cb)
        self.assertIn('--target-dir "$ldir/target"', cb)
        self.assertIn('target-seed" "$ldir/target"', cb)
        self.assertIn('CARGO_TARGET_DIR="$ldir/target-xtask"', cb)
        self.assertNotIn('"$dir/target', cb)
        self.assertIn("export CMTY_LANE_BUILD_DIR=", cb)
        ln = read(os.path.join(HERE, "lane-new"))
        self.assertIn('target "$lane"', ln)
        self.assertIn("export TMPDIR=$ltmp", ln)


if __name__ == "__main__":
    unittest.main()
