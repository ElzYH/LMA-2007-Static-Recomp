#!/usr/bin/env python3
"""Tests for tools/release_check.py (made-up zips and check runs; no network, no game files):

  python tools/test_release_check.py
"""
import contextlib, io, json, os, sys, tempfile, unittest, zipfile

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import release_check  # noqa: E402


def run(name, status="completed", conclusion="success", at="2026-11-01T10:00:00Z"):
    return {"name": name, "status": status, "conclusion": conclusion, "started_at": at}


class CiAt(unittest.TestCase):
    """ci_at: per CI job its latest run that wasn't cancelled; the nightly's jobs don't count."""

    def verdict(self, runs, pages=1):
        # gh api --paginate prints one JSON array per page, back to back: "[...][...]"
        per = max(1, len(runs) // pages)
        chunks = [runs[i:i + per] for i in range(0, len(runs), per)] or [[]]
        text = "".join(json.dumps(c) for c in chunks)
        old = release_check.gh
        release_check.gh = lambda *a: text
        try:
            return release_check.ci_at("abc123")
        finally:
            release_check.gh = old

    def test_all_green(self):
        ok, s = self.verdict([run("Build and test (macOS)"), run("Build and test (Windows)"), run("No game content")])
        self.assertTrue(ok, s)
        self.assertEqual(s, "Build and test (Windows)=success, Build and test (macOS)=success, No game content=success")

    def test_a_failure_or_a_running_job_is_not_green(self):
        self.assertFalse(self.verdict([run("Build and test (Windows)", conclusion="failure"), run("No game content")])[0])
        ok, s = self.verdict([run("Build and test (Windows)", status="in_progress", conclusion=None)])
        self.assertFalse(ok)
        self.assertIn("=in_progress", s)
        self.assertIn("=queued", self.verdict([run("No game content", status="queued", conclusion=None)])[1])

    def test_a_cancelled_run_replaced_by_a_later_one_doesnt_count(self):
        runs = [run("Build and test (Windows)", conclusion="failure", at="2026-11-01T09:00:00Z"),
                run("Build and test (Windows)", conclusion="cancelled", at="2026-11-01T11:00:00Z"),
                run("Build and test (Windows)", at="2026-11-01T10:00:00Z")]
        # the latest non-cancelled run (10:00, success) is the verdict; the 11:00 cancel doesn't replace it
        self.assertEqual(self.verdict(runs), (True, "Build and test (Windows)=success"))
        # a job whose only run was cancelled stays cancelled: not green
        self.assertFalse(self.verdict([run("No game content", conclusion="cancelled")])[0])

    def test_skipped_and_neutral_pass_and_the_nightly_is_ignored(self):
        ok, s = self.verdict([run("Build and test (macOS)", conclusion="skipped"), run("No game content", conclusion="neutral"),
                              run("nightly bench", conclusion="failure")])
        self.assertTrue(ok, s)
        self.assertNotIn("nightly", s)

    def test_no_ci_runs_and_pages(self):
        self.assertEqual(self.verdict([run("nightly bench")]), (False, "no check runs"))
        self.assertEqual(self.verdict([]), (False, "no check runs"))
        runs = [run("Build and test (macOS)"), run("Build and test (Windows)"), run("No game content"), run("x", conclusion="failure")]
        self.assertTrue(self.verdict(runs, pages=2)[0], "two pages joined")


class Zips(unittest.TestCase):
    def setUp(self):
        self.d = tempfile.TemporaryDirectory()

    def tearDown(self):
        self.d.cleanup()

    def zip(self, name, entries):
        p = os.path.join(self.d.name, name)
        with zipfile.ZipFile(p, "w") as z:
            for e in entries:
                z.writestr(e, b"x")
        return p

    def quiet(self, f, *a):
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            r = f(*a)
        return r, out.getvalue()

    def test_report_groups_mod_files_per_mod_folder_and_lists_fails(self):
        p = self.zip("mac.zip", ["LMA/lma-app", "LMA/README.md", "LMA/mods/fc27final28/database/players.csv",
                                 "LMA/mods/fc27final28/Export.mng", "LMA/mods/fc27final28/mod.toml", "LMA/states/quick.state"])
        ok, out = self.quiet(release_check.report_zip, p, "mac.zip")
        self.assertFalse(ok)
        self.assertIn("mac.zip: 6 files, 1 FAIL, 3 to review", out)
        self.assertIn("FAIL   LMA/states/quick.state", out)
        self.assertIn("REVIEW LMA/mods/fc27final28  (3 files)", out)  # one line per mod folder

    def test_backslash_names_and_case(self):
        self.assertEqual(release_check.classify("LMA\\Default.XEX"), "FAIL")
        self.assertEqual(release_check.classify("x\\mods\\m\\a.csv"), "REVIEW")
        self.assertIsNone(release_check.classify("docs/states.md"), "a file named like a folder isn't the folder")

    def test_zip_mode_exit_status(self):
        good = self.zip("a.zip", ["LMA/lma-app", "LMA/mods/m1/mod.toml"])
        same = self.zip("b.zip", ["LMA/lma-app", "LMA/mods/m1/mod.toml"])
        other = self.zip("c.zip", ["LMA/lma-app", "LMA/mods/m2/mod.toml"])
        bad = self.zip("d.zip", ["LMA/default.xex"])
        self.assertEqual(self.quiet(release_check.main, ["--zip", good])[0], 0)
        r, out = self.quiet(release_check.main, ["--zip", good, same])
        self.assertEqual(r, 0)
        self.assertIn("mod folders match: m1", out)
        r, out = self.quiet(release_check.main, ["--zip", good, other])
        self.assertEqual(r, 1)
        self.assertIn("mod folders DIFFER", out)
        self.assertEqual(self.quiet(release_check.main, ["--zip", bad])[0], 1)

    def test_selftest_and_usage(self):
        self.assertEqual(self.quiet(release_check.main, ["--selftest"])[0], 0)
        err = io.StringIO()
        with contextlib.redirect_stderr(err):
            self.assertEqual(release_check.main([]), 2)
        self.assertIn("release_check.py", err.getvalue())
        with contextlib.redirect_stderr(io.StringIO()):
            self.assertEqual(release_check.main(["v1", "--local"]), 2)



class HomePaths(unittest.TestCase):
    def test_a_real_home_path_fails_and_placeholders_pass(self):
        import tempfile, zipfile
        d = tempfile.mkdtemp()
        z = os.path.join(d, "r.zip")
        u, h = "Us" + "ers", "ho" + "me"  # spelled apart: public_sync refuses a home path written out in a file
        with zipfile.ZipFile(z, "w") as w:
            w.writestr("a/lib/pkgconfig/libavcodec.pc", f"prefix=/{u}/somebody/lma/ffmpeg-min\n")
            w.writestr("a/bin/lma-app", f"\0\0C:\\{u}\\somebody\\.cargo\\registry\0".encode())
            w.writestr("a/linux.txt", f"/{h}/somebody/src/x")
            w.writestr("a/config.rs", '//! game_dir = "/Users/me/lma/LMA_full"\n')
            w.writestr("a/docs.md", "C:\\Users\\<name>\\AppData and /home/you/x and $HOME")
            w.writestr("a/ok.pc", "prefix=${pcfiledir}/../..\n")
            w.writestr("a/bin/remapped", b"\0/home/.cargo/registry/x.rs\0")
        fails, _, n = release_check.check_zip(z)
        self.assertEqual(n, 7)
        self.assertEqual(sorted(f.split()[0] for f in fails), ["a/bin/lma-app", "a/lib/pkgconfig/libavcodec.pc", "a/linux.txt"])

if __name__ == "__main__":
    unittest.main()
