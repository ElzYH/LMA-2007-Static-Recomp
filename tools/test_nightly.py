#!/usr/bin/env python3
"""Tests for tools/nightly.py's parsers and summary text (no game files, no gh):

  python tools/test_nightly.py
"""
import os, sys, unittest

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import nightly  # noqa: E402


def status(s, fps, low, game, colour=False):
    line = f"lma_app: {s}s: {fps} fps (1% low {low}) | game {game} fps"
    return f"\x1b[32m{line}\x1b[0m" if colour else line


class FpsStats(unittest.TestCase):
    def test_skips_the_load_and_takes_medians_and_the_worst_low(self):
        log = "\n".join([status(5, 10, 2, 10), status(10, 20, 3, 20), status(15, 58, 40, 60, colour=True),
                         status(20, 60, 50, 60), status(25, 59, 30, 59)])
        st = nightly.fps_stats(log)
        # 5 s and 10 s are the load (not > 10); the coloured line still counts
        self.assertEqual(st, {"fps": 59, "low": 30, "low_med": 40, "game": 60, "samples": 3})

    def test_no_line_after_the_load_is_none(self):
        self.assertIsNone(nightly.fps_stats(status(10, 60, 60, 60)))
        self.assertIsNone(nightly.fps_stats("no status lines"))


class DayTimes(unittest.TestCase):
    def test_from_the_calendars_x_to_the_first_screen_after_updating(self):
        log = "\n".join([
            "  1.0s day 1 a: inbox d=0.10 -> ['press A']",
            "  2.0s day 1 a: calendar d=0.10 -> ['wait 30']",  # on the calendar, no X yet
            "  3.0s day 1 a: calendar d=0.10 -> ['press X']",
            "  4.0s day 1 a: updating d=0.50 -> ['wait 30']",
            "  9.5s day 1 a: calendar d=0.10 -> ['wait 30']",  # still the update
            " 10.2s day 2 b: inbox d=0.10 -> ['press A']",
            "noise line",
            " 20.0s day 2 b: calendar d=0.10 -> ['press X']",
            " 23.0s day 3 c: news d=0.20 -> ['press B']",
            " 30.0s day 3 c: calendar d=0.10 -> ['press X']",  # never finishes: not counted
        ])
        self.assertEqual(nightly.day_times(log), [7.2, 3.0])

    def test_no_calendar_no_times(self):
        self.assertEqual(nightly.day_times("  1.0s day 1 a: inbox d=0.10 -> ['press A']"), [])


def summary(machine, commit, numbers, steps=()):
    return {"machine": machine, "commit": commit, "steps": list(steps) + [{"name": "bench", "result": "PASS", "numbers": numbers}]}


class BenchTable(unittest.TestCase):
    def test_columns_per_machine_deltas_and_missing_cells(self):
        mac = summary("mac", "0123456789", {"night fps": 58.5, "boot s": 12})
        pc = summary("pc", "abcdef0123", {"night fps": 60, "day s": 7.5})
        table = nightly.bench_table([mac, pc], previous={"mac": {"night fps": 57, "boot s": 12}})
        self.assertEqual(table.splitlines(), [
            "| metric | mac 0123456 | pc abcdef0 |",
            "|---|---|---|",
            "| night fps | 58.5 (+1.5) | 60 |",
            "| boot s | 12 | – |",  # unchanged: no delta
            "| day s | – | 7.5 |",
        ])

    def test_no_bench_numbers_no_table(self):
        self.assertEqual(nightly.bench_table([{"machine": "mac", "steps": [{"name": "fps", "result": "PASS"}]}]), "")
        self.assertEqual(nightly.bench_table([summary("mac", "1", {})]), "")

    def test_a_posted_table_parses_back_without_its_deltas(self):
        mac = summary("mac", "0123456789", {"night fps": 58.5, "boot s": 12})
        pc = summary("pc", "abcdef0123", {"night fps": 60, "day s": -1})
        table = nightly.bench_table([mac, pc], previous={"mac": {"night fps": 57}})
        self.assertEqual(nightly.parse_bench_table("**Nightly benchmark**\n\n" + table + "\n"),
                         {"mac": {"night fps": 58.5, "boot s": 12.0}, "pc": {"night fps": 60.0, "day s": -1.0}})
        self.assertEqual(nightly.parse_bench_table("no table"), {})


class AudioStats(unittest.TestCase):
    def test_underruns_during_play_only(self):
        u = "audio: underrun (ring empty)"
        log = "\n".join([
            u, status(5, 60, 60, 60), u,  # the load
            status(15, 60, 60, 60), u, u,
            status(20, 60, 60, 60), u,
            status(25, 60, 60, 60),
            u, u, u,  # the shutdown, after the last status line
            "audio: 1 stale blocks, 0 decode errors, 9 underruns, 4 frames dropped",
            "audio: 2 stale blocks, 3 decode errors, 9 underruns, 5 frames dropped",
        ])
        self.assertEqual(nightly.audio_stats(log), {"underruns": 3, "stale": 2, "decode_errors": 3, "dropped": 5, "seconds": 25})

    def test_older_invariant_line_without_frames_dropped(self):
        st = nightly.audio_stats(status(15, 60, 60, 60) + "\naudio: 4 stale blocks, 1 decode errors, 0 underruns")
        self.assertEqual((st["stale"], st["decode_errors"], st["dropped"]), (4, 1, 0))

    def test_empty_log(self):
        self.assertEqual(nightly.audio_stats(""), {"underruns": 0, "stale": 0, "decode_errors": 0, "dropped": 0, "seconds": 0})


class RegressResults(unittest.TestCase):
    def test_pass_and_fail_lines_by_kind_and_case(self):
        out = "building\nPASS fingerprint day: 124f031f2d56\nFAIL frames match_night: 3/31 differ\nPASS  bad spacing: x\n"
        self.assertEqual(nightly.regress_results(out), {
            "fingerprint day": (True, "PASS fingerprint day: 124f031f2d56"),
            "frames match_night": (False, "FAIL frames match_night: 3/31 differ"),
        })


class MergeText(unittest.TestCase):
    def test_failures_first_and_the_title_counts_them(self):
        mac = {"machine": "mac", "commit": "0123456789", "steps": [
            {"name": "parts", "result": "PASS", "detail": "built"},
            {"name": "fps", "result": "FAIL", "detail": "night 41 fps"},
            {"name": "audio", "result": "SKIP"},
        ]}
        pc = {"machine": "pc", "commit": "abcdef0", "steps": [{"name": "season", "result": "FAIL", "detail": "crash day 12"}]}
        title, body = nightly.merge_text([mac, pc])
        self.assertEqual(title, "nightly: 2 failed")
        self.assertEqual(body.splitlines(), [
            "mac 0123456 fps: FAIL night 41 fps",
            "pc abcdef0 season: FAIL crash day 12",
            "mac 0123456 parts: ok built",
            "mac 0123456 audio: skip",
        ])

    def test_all_passed(self):
        title, body = nightly.merge_text([{"machine": "mac", "commit": "fedcba98", "steps": [{"name": "bench", "result": "PASS"}]}])
        self.assertEqual((title, body), ("nightly: all passed", "mac fedcba9 bench: ok"))


if __name__ == "__main__":
    unittest.main()
