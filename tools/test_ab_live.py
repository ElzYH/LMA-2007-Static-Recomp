#!/usr/bin/env python3
"""Tests for tools/ab_live.py (no game, no lma-app: `live` is replaced):

  python tools/test_ab_live.py
"""
import contextlib, io, os, sys, unittest
from unittest import mock

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import ab_live  # noqa: E402


def status(s, fps, low):
    return f"lma_app: {s}s: {fps} fps (1% low {low}) | game 60 fps"


class Summarise(unittest.TestCase):
    def test_medians_of_the_windows_from_10_s_on(self):
        text = "\n".join([status(5, 10, 1), status(10, 58, 40), status(15, 60, 50), status(20, 59, 45), status(25, 57, 30)])
        # 5 s is the load; 10 s counts (>= 10)
        self.assertEqual(ab_live.summarise(text), (58.5, 42.5))

    def test_a_panic_or_no_windows_is_none(self):
        self.assertIsNone(ab_live.summarise(status(15, 60, 50) + "\nthread 'main' panicked at src/x.rs:1"))
        self.assertIsNone(ab_live.summarise(status(5, 60, 50)))
        self.assertIsNone(ab_live.summarise(""))


class Side(unittest.TestCase):
    def test_name_dir_and_environment(self):
        self.assertEqual(ab_live.side(["a", "/b", "X=1", "Y=p=q"]), ("a", "/b", {"X": "1", "Y": "p=q"}))
        self.assertEqual(ab_live.side(["a", "/b"]), ("a", "/b", {}))


class Main(unittest.TestCase):
    def run_main(self, argv, results):
        calls = []

        def live(build, env, xex, state, secs, cwd):
            calls.append((build, env, xex, state, secs))
            return results[build].pop(0)

        out = io.StringIO()
        with mock.patch.object(sys, "argv", ["ab_live.py"] + argv), mock.patch.object(ab_live, "live", live), \
                mock.patch.object(ab_live.tempfile, "mkdtemp", lambda prefix: "/nonexistent"), contextlib.redirect_stdout(out):
            ab_live.main()
        return calls, out.getvalue()

    def test_rounds_alternate_the_order_and_the_medians_skip_failed_runs(self):
        argv = ["--state", "/s.state", "--xex", "/x.xex", "--rounds", "3", "--secs", "20",
                "old", "/A", "K=1", "--", "new", "/B", "K=2"]
        results = {"/A": [(50, 30), None, (52, 34)], "/B": [(60, 40), (58, 38), (59, 39)]}
        calls, out = self.run_main(argv, results)
        self.assertEqual([c[0] for c in calls], ["/A", "/B", "/B", "/A", "/A", "/B"], "A first in odd rounds, B first in even ones")
        self.assertEqual(calls[0], ("/A", {"K": "1"}, "/x.xex", "/s.state", 20))
        self.assertEqual(calls[1][1], {"K": "2"})
        self.assertIn("  r2 old: no status lines / panic", out)
        self.assertIn("old: fps 50 / 52 median 51.0; 1% low 30 / 34 median 32.0", out)
        self.assertIn("new: fps 60 / 58 / 59 median 59; 1% low 40 / 38 / 39 median 39", out)

    def test_a_side_with_no_good_run(self):
        _, out = self.run_main(["--state", "/s", "--rounds", "1", "a", "/A", "--", "b", "/B"], {"/A": [None], "/B": [(60, 40)]})
        self.assertIn("a: no runs", out)

    def test_usage_without_a_state_or_the_separator(self):
        for argv in (["a", "/A", "--", "b", "/B"], ["--state", "/s", "a", "/A", "b", "/B"]):
            with mock.patch.object(sys, "argv", ["ab_live.py"] + argv), self.assertRaises(SystemExit) as e:
                ab_live.main()
            self.assertEqual(e.exception.code, ab_live.__doc__)


if __name__ == "__main__":
    unittest.main()
