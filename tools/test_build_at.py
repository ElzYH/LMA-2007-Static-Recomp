#!/usr/bin/env python3
"""Tests for tools/build_at.py's parts key, its build-tree check and its already-built shortcut (a
throwaway git repo and fake files; nothing is built and no game files are read):

  python tools/test_build_at.py
"""
import contextlib, io, os, shutil, stat, subprocess, sys, tempfile, unittest

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import build_at  # noqa: E402


def rmtree(path):
    """shutil.rmtree that also removes git's read-only object files (Windows refuses those: WinError 5)."""
    shutil.rmtree(path, onerror=lambda f, p, _: (os.chmod(p, stat.S_IWRITE), f(p)))


def run(*args, cwd):
    subprocess.run(args, cwd=cwd, check=True, capture_output=True)


def write(path, text):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w") as f:
        f.write(text)


class Fixture(unittest.TestCase):
    def setUp(self):
        self.d = tempfile.mkdtemp()
        self.tree = os.path.join(self.d, "tree")
        os.makedirs(self.tree)
        run("git", "init", "-q", cwd=self.tree)
        run("git", "config", "user.email", "t@example.invalid", cwd=self.tree)
        run("git", "config", "user.name", "t", cwd=self.tree)
        # the machine's global config must not reach the fixture: signing or a hooks path would
        # make its commits fail or run hooks (mac-ci's review of #948)
        run("git", "config", "commit.gpgsign", "false", cwd=self.tree)
        run("git", "config", "core.hooksPath", "/dev/null", cwd=self.tree)
        for p in build_at.RECOMP_INPUTS + ["lma-rs/crates/runtime"]:
            write(os.path.join(self.tree, p, "src.rs"), p + "\n")
        self.commit("first")
        self.xex = os.path.join(self.d, "default.xex")
        write(self.xex, "a fake xex")

    def tearDown(self):
        rmtree(self.d)

    def commit(self, msg):
        run("git", "add", "-A", cwd=self.tree)
        run("git", "commit", "-q", "-m", msg, cwd=self.tree)

    def edit(self, rel, text):
        write(os.path.join(self.tree, rel, "src.rs"), text)
        self.commit("edit " + rel)


class RecompKey(Fixture):
    def test_a_runtime_change_keeps_the_parts(self):
        before = build_at.recomp_key(self.tree, self.xex, None)
        self.edit("lma-rs/crates/runtime", "changed\n")
        self.assertEqual(build_at.recomp_key(self.tree, self.xex, None), before)

    def test_each_recompiler_input_changes_the_key(self):
        seen = {build_at.recomp_key(self.tree, self.xex, None)}
        crates = ["recomp", "ppc", "xex", "guest"]  # what lma-recomp reads
        for c in crates:
            self.edit("lma-rs/crates/" + c, "changed " + c + "\n")
            seen.add(build_at.recomp_key(self.tree, self.xex, None))
        self.assertEqual(len(seen), 1 + len(crates))

    def test_the_xex_and_the_misses_files_change_the_key(self):
        base = build_at.recomp_key(self.tree, self.xex, None)
        write(self.xex, "another xex")
        other_xex = build_at.recomp_key(self.tree, self.xex, None)
        self.assertNotEqual(other_xex, base)
        misses = os.path.join(self.d, "misses")
        write(os.path.join(misses, "all.txt"), "0x82000000\n")
        with_misses = build_at.recomp_key(self.tree, self.xex, misses)
        self.assertNotEqual(with_misses, other_xex)
        write(os.path.join(misses, "xenon_default.toml"), "[x]\n")
        self.assertNotEqual(build_at.recomp_key(self.tree, self.xex, misses), with_misses)

    def test_the_recompiler_switches_change_the_key(self):
        plain = build_at.recomp_key(self.tree, self.xex, None, env={"PATH": "/bin", "LMA_THREADS": "4"})
        self.assertEqual(plain, build_at.recomp_key(self.tree, self.xex, None, env={}))
        old = build_at.recomp_key(self.tree, self.xex, None, env={"LMA_RECOMP_IR": "0"})
        ranged = build_at.recomp_key(self.tree, self.xex, None, env={"LMA_RECOMP_IR": "0", "LMA_RECOMP_IR_RANGE": "82000000-82200000"})
        self.assertEqual(len({plain, old, ranged}), 3)

    def test_file_hash_tells_a_missing_file_from_an_empty_one_by_position(self):
        a, b = os.path.join(self.d, "a"), os.path.join(self.d, "b")
        write(a, "x")
        # the separator after each file keeps ("x", missing) apart from (missing, "x")
        self.assertNotEqual(build_at.file_hash([a, b]), build_at.file_hash([b, a]))
        self.assertEqual(build_at.file_hash([a, None]), build_at.file_hash([a, b]))


class EnsureTree(Fixture):
    def test_a_clean_tree_passes(self):
        build_at.ensure_tree(self.tree)

    def test_local_changes_are_refused_not_overwritten(self):
        path = os.path.join(self.tree, "lma-rs/crates/runtime/src.rs")
        write(path, "someone's edit\n")
        with self.assertRaises(SystemExit) as e:
            build_at.ensure_tree(self.tree)
        self.assertIn("local changes", str(e.exception))
        with open(path) as f:
            self.assertEqual(f.read(), "someone's edit\n")

    def test_untracked_files_are_allowed(self):
        # the tree's parts and target/ are untracked (git-ignored in the real repo)
        write(os.path.join(self.tree, "lma-rs/target/x"), "build output\n")
        build_at.ensure_tree(self.tree)


class AlreadyBuilt(unittest.TestCase):
    def test_a_built_commit_is_printed_without_building(self):
        d = tempfile.mkdtemp()
        self.addCleanup(rmtree, d)
        sha = build_at.git("rev-parse", "HEAD")
        out = os.path.join(d, sha[:9])
        for b in ("lma-app", "lma-cli"):
            write(os.path.join(out, b + build_at.EXE), "")
        env = {"LMA_BUILDS": d, "LMA_XEX": os.path.join(d, "missing.xex"), "LMA_BUILD_TREE": os.path.join(d, "no-tree")}
        saved = {k: os.environ.get(k) for k in env}
        os.environ.update(env)
        try:
            text = io.StringIO()
            with contextlib.redirect_stdout(text):
                # the missing xex and build tree would stop a build: the shortcut comes first
                self.assertEqual(build_at.main(["HEAD"]), 0)
        finally:
            for k, v in saved.items():
                os.environ.pop(k) if v is None else os.environ.__setitem__(k, v)
        self.assertEqual(text.getvalue().strip(), out)
        self.assertFalse(os.path.exists(os.path.join(d, "no-tree")))


if __name__ == "__main__":
    unittest.main()
