#!/usr/bin/env python3
"""Tests for xtask-bin (hermetic: temporary git repos and CARGO_HOME; nothing is built). Run: python3 test_xtask_bin.py"""
import importlib.machinery, importlib.util, os, shutil, subprocess, sys, tempfile, unittest

sys.dont_write_bytecode = True

HERE = os.path.dirname(os.path.abspath(__file__))
_loader = importlib.machinery.SourceFileLoader("xtask_bin", os.path.join(HERE, "xtask-bin"))
_spec = importlib.util.spec_from_loader("xtask_bin", _loader)
xb = importlib.util.module_from_spec(_spec)
_loader.exec_module(xb)

TC = "rustc 1.99.1 (58cf8f9c3); host: x86_64-unknown-linux-gnu; cargo 1.99.1"


def sh(d, *cmd):
    subprocess.run(cmd, cwd=d, check=True, capture_output=True)


class Key(unittest.TestCase):
    def test_key_changes_with_tree_toolchain_and_profile_only(self):
        k = xb.make_key("a" * 40, TC, "p1")
        self.assertEqual(k, xb.make_key("a" * 40, TC, "p1"), "same inputs, same key")
        self.assertTrue(k.startswith("a" * 40 + "-"))
        self.assertNotEqual(k, xb.make_key("b" * 40, TC, "p1"), "xtask tree")
        self.assertNotEqual(k, xb.make_key("a" * 40, TC.replace("1.99.1", "1.99.2"), "p1"), "toolchain line")
        self.assertNotEqual(k, xb.make_key("a" * 40, TC, "p2"), "profile digest")
        e = xb.make_key("a" * 40, TC, "p1", [("ci/u.sh", b"x\n")])
        self.assertNotEqual(e, k, "an included file outside tools/xtask")
        self.assertEqual(e, xb.make_key("a" * 40, TC, "p1", [("ci/u.sh", b"x\n")]))
        self.assertNotEqual(e, xb.make_key("a" * 40, TC, "p1", [("ci/u.sh", b"y\n")]))

    def test_blob_id_is_gits(self):
        o = subprocess.run(["git", "hash-object", "--stdin"], input=b"x\n", capture_output=True)
        self.assertEqual(xb.blob_id(b"x\n"), o.stdout.decode().strip())

    def test_dep_info_inputs_outside_the_key_are_found(self):
        deps = xb.dep_info_paths("/s/.target/release/xtask: /s/.src/tools/xtask/src/main.rs /s/.src/ci/u.sh /s/.src/ci/other.sh /r/serde/lib.rs\n")
        self.assertEqual(xb.uncovered_inputs(deps, "/s/.src", [("ci/u.sh", b"")]), ["/s/.src/ci/other.sh"])
        self.assertEqual(xb.uncovered_inputs(deps, "/s/.src", [("ci/u.sh", b""), ("ci/other.sh", None)]), [])

    def test_toolchain_line_is_xtasks(self):
        self.assertEqual(xb.toolchain_line("rustc 1\n  host: x\n\n", "cargo 1\n"), "rustc 1; host: x; cargo 1")
        self.assertEqual(xb.toolchain_line(None, "cargo 1"), "unavailable")


class Tree(unittest.TestCase):
    def setUp(self):
        self.d = tempfile.mkdtemp(prefix="xtask-bin-test-")
        sh(self.d, "git", "init", "-q")
        os.makedirs(os.path.join(self.d, "tools/xtask/src"))
        with open(os.path.join(self.d, "tools/xtask/src/main.rs"), "w") as f:
            f.write("fn main() {}\n")
        with open(os.path.join(self.d, "README"), "w") as f:
            f.write("x\n")
        sh(self.d, "git", "add", "-A")
        sh(self.d, "git", "-c", "user.email=t@t", "-c", "user.name=t", "commit", "-qm", "one")

    def tearDown(self):
        shutil.rmtree(self.d)

    def head_tree(self):
        return subprocess.run(["git", "-C", self.d, "rev-parse", "HEAD:tools/xtask"], capture_output=True, text=True).stdout.strip()

    def test_clean_tree_is_heads_and_other_files_do_not_count(self):
        t = xb.tree_id(self.d)
        self.assertEqual(t, self.head_tree())
        with open(os.path.join(self.d, "README"), "a") as f:
            f.write("dirty outside tools/xtask\n")
        self.assertEqual(xb.tree_id(self.d), t)

    def test_working_edits_and_new_files_change_the_tree_and_leave_the_index_alone(self):
        t = xb.tree_id(self.d)
        idx = open(os.path.join(self.d, ".git/index"), "rb").read()
        with open(os.path.join(self.d, "tools/xtask/src/main.rs"), "a") as f:
            f.write("// edit\n")
        t2 = xb.tree_id(self.d)
        self.assertNotEqual(t2, t)
        self.assertEqual(open(os.path.join(self.d, ".git/index"), "rb").read(), idx, "the repo's index is untouched")
        with open(os.path.join(self.d, "tools/xtask/src/new.rs"), "w") as f:
            f.write("\n")
        t3 = xb.tree_id(self.d)
        self.assertNotIn(t3, (t, t2))
        os.unlink(os.path.join(self.d, "tools/xtask/src/new.rs"))
        self.assertEqual(xb.tree_id(self.d), t2, "same working files, same tree")
        # includes outside tools/xtask are external inputs (a string literal that only looks like one is not)
        os.makedirs(os.path.join(self.d, "ci"))
        with open(os.path.join(self.d, "ci/u.sh"), "w") as f:
            f.write("echo\n")
        with open(os.path.join(self.d, "tools/xtask/src/main.rs"), "w") as f:
            f.write('const U: &str = include_str!("../../../ci/u.sh");\nconst I: &str = include_str!("main.rs");\n'
                    'const T: &str = "include_str!(\\"../../../ci/no.sh\\")";\nfn main() {}\n')
        self.assertEqual(xb.external_inputs(self.d), [("ci/u.sh", b"echo\n")])
        # the tree can be exported for the build
        o = subprocess.run(["git", "-C", self.d, "archive", "--format=tar", t2], capture_output=True)
        self.assertEqual(o.returncode, 0)


class Profile(unittest.TestCase):
    def test_config_chain_follows_includes_and_digest_follows_content(self):
        d = tempfile.mkdtemp(prefix="xtask-bin-test-")
        try:
            home, fleet, cmeet = (os.path.join(d, n) for n in ("cargo", "fleet", "cmeet"))
            for p in (home, fleet, os.path.join(cmeet, ".cargo")):
                os.makedirs(p)
            with open(os.path.join(home, "config.toml"), "w") as f:
                f.write('include = ["../fleet/dev-profile.toml", "../fleet/missing.toml"]\n')
            prof = os.path.join(fleet, "dev-profile.toml")
            with open(prof, "w") as f:
                f.write("[profile.release]\ndebug = 0\n")
            with open(os.path.join(cmeet, ".cargo/config.toml"), "w") as f:
                f.write('[alias]\nxtask = "run"\n')
            old = os.environ.get("CARGO_HOME")
            os.environ["CARGO_HOME"] = home
            try:
                chain = xb.config_chain(cmeet)
            finally:
                if old is None:
                    del os.environ["CARGO_HOME"]
                else:
                    os.environ["CARGO_HOME"] = old
            self.assertEqual(chain, [os.path.join(home, "config.toml"), prof, os.path.join(cmeet, ".cargo/config.toml")])
            p1 = xb.profile_digest(chain)
            self.assertEqual(p1, xb.profile_digest(chain))
            with open(prof, "w") as f:
                f.write("[profile.release]\ndebug = 1\n")
            self.assertNotEqual(xb.profile_digest(chain), p1, "a profile change is a new key")
        finally:
            shutil.rmtree(d)


class Env(unittest.TestCase):
    def test_cargo_run_environment_is_replayed_with_todays_paths(self):
        base = {"HOME": "/h", "LD_LIBRARY_PATH": "/usr/lib", "CARGO_TARGET_DIR": "/x"}
        seen = {"HOME": "/h", "LD_LIBRARY_PATH": "/b/.target/release/deps:/b/.target/release:/usr/lib",
                "CARGO_MANIFEST_DIR": "/b/.src/tools/xtask", "CARGO_PKG_NAME": "xtask", "CARGO_TARGET_DIR": "/x"}
        d = xb.env_delta(base, seen)
        self.assertEqual(d["LD_LIBRARY_PATH"], ["prefix", "/b/.target/release/deps:/b/.target/release"])
        self.assertNotIn("HOME", d)
        self.assertNotIn("CARGO_TARGET_DIR", d)
        subst = [("/b/.src/tools/xtask", "/lane/cmeet/tools/xtask"), ("/b/.target", "/lane/cmeet/tools/xtask/target")]
        out = xb.apply_delta({"HOME": "/h", "LD_LIBRARY_PATH": "/usr/lib"}, d, subst)
        self.assertEqual(out["CARGO_MANIFEST_DIR"], "/lane/cmeet/tools/xtask")
        self.assertEqual(out["CARGO_PKG_NAME"], "xtask")
        self.assertEqual(out["LD_LIBRARY_PATH"],
                         "/lane/cmeet/tools/xtask/target/release/deps:/lane/cmeet/tools/xtask/target/release:/usr/lib")
        self.assertEqual(xb.apply_delta({}, d, subst)["LD_LIBRARY_PATH"],
                         "/lane/cmeet/tools/xtask/target/release/deps:/lane/cmeet/tools/xtask/target/release")

    def test_only_a_fifo_jobserver_is_replayed(self):
        fifo = ["set", "-j --jobserver-auth=fifo:/run/j"]
        self.assertEqual(xb.apply_delta({}, {"CARGO_MAKEFLAGS": fifo}, [])["CARGO_MAKEFLAGS"], fifo[1])
        fds = {"CARGO_MAKEFLAGS": ["set", "-j --jobserver-fds=3,4 --jobserver-auth=3,4"]}
        self.assertEqual(xb.apply_delta({"CARGO_MAKEFLAGS": "mine"}, fds, []), {"CARGO_MAKEFLAGS": "mine"})


if __name__ == "__main__":
    unittest.main()
