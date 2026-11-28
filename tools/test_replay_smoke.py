#!/usr/bin/env python3
"""Tests for tools/replay_smoke.py's planning (no lma-app, no game data):

  python tools/test_replay_smoke.py
"""
import contextlib, io, os, sys, tempfile, types, unittest

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import replay_smoke as rs  # noqa: E402


class Recording(unittest.TestCase):
    def setUp(self):
        self.t = tempfile.TemporaryDirectory()
        self.addCleanup(self.t.cleanup)
        self.rec = os.path.join(self.t.name, "s1.txt")

    def write(self, text, *extra):
        with open(self.rec, "w") as f:
            f.write(text)
        for ext in extra:
            open(self.rec + ext, "wb").close()


class Span(Recording):
    def test_first_to_last_event_at_20_ms_a_unit(self):
        # times are in millions of guest instructions, 20 ms each
        self.write("# header\n100:0010:4\n\n600:0020:4  # a comment\n300:0040:4\n")
        self.assertAlmostEqual(rs.span_seconds(self.rec), 10.0)

    def test_no_events_is_zero(self):
        self.write("# only comments\n\n")
        self.assertEqual(rs.span_seconds(self.rec), 0.0)


class Env(Recording):
    BASE = {"LMA_LOAD": "x.state", "LMA_INPUT": "1:2:3", "LMA_DETERMINISTIC": "1", "LMA_RECORD": "r", "HOME": "/h"}

    def test_a_journal_replays_exactly(self):
        self.write("1:0010:4\n", ".journal", ".state")
        env = rs.replay_env(self.rec, self.BASE)
        self.assertEqual(env, {"LMA_REPLAY": self.rec, "LMA_INPUT_LIVE": "1", "HOME": "/h"})

    def test_without_one_the_presses_run_from_the_start_state(self):
        self.write("1:0010:4\n", ".state")
        env = rs.replay_env(self.rec, self.BASE)
        self.assertEqual(env, {"LMA_LOAD": self.rec + ".state", "LMA_INPUT": "@" + self.rec, "LMA_INPUT_LIVE": "1", "HOME": "/h"})

    def test_the_callers_environment_is_left_alone(self):
        self.write("1:0010:4\n", ".journal")
        base = dict(self.BASE)
        rs.replay_env(self.rec, base)
        self.assertEqual(base, self.BASE)


class NoState(Recording):
    def test_a_recording_without_its_state_fails_before_starting_the_app(self):
        self.write("1:0010:4\n")
        args = types.SimpleNamespace(out=os.path.join(self.t.name, "shots"), extra=60, app="/nonexistent/lma-app", xex="x", every=10)
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            self.assertFalse(rs.replay(self.rec, args))
        self.assertIn("s1: FAIL (no start state", out.getvalue())


if __name__ == "__main__":
    unittest.main()
