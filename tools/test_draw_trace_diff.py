#!/usr/bin/env python3
"""Tests for tools/draw_trace_diff.py on synthetic LMA_DRAW_TRACE records (no game data):

  python tools/test_draw_trace_diff.py
"""
import contextlib, io, os, struct, sys, tempfile, unittest
from unittest import mock

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import draw_trace_diff as dtd  # noqa: E402


def trace(frames=range(1, 6), draws=4, cp_ahead=100, headless=False):
    """Render frames of `draws` draws, CP frames `cp_ahead` ahead: draw 2's pixel constants change
    in frame 3 only, draw 1's vertex shader from frame 3 on (a lasting change, not a glitch).
    `headless`: lma-cli's trace, every record with render frame 0."""
    data = b""
    for f in frames:
        for i in range(draws):
            h = [10 + i, 20 + i, 30 + i, 40 + i, 50 + i]
            if f == 3 and i == 2:
                h[3] = 99
            if f >= 3 and i == 1:
                h[0] = 77
            data += struct.pack("<8I", 0 if headless else f, f + cp_ahead, i, *h)
    return data


class Load(unittest.TestCase):
    def test_frames_draws_and_the_offset(self):
        by_frame, off, n = dtd.load(trace())
        self.assertEqual((off, n, sorted(by_frame)), (100, 20, [1, 2, 3, 4, 5]))
        self.assertEqual(by_frame[3][2], [12, 22, 32, 99, 52])

    def test_a_cut_short_last_record_is_ignored(self):
        _, _, n = dtd.load(trace() + b"\x01" * 31)
        self.assertEqual(n, 20)

    def test_headless_traces_number_by_the_cp(self):
        by_frame, off, n = dtd.load(trace(headless=True))
        self.assertEqual((off, n, sorted(by_frame)), (0, 20, [101, 102, 103, 104, 105]))
        self.assertEqual(sorted(by_frame[103]), [0, 1, 2, 3])

    def test_the_most_common_offset_wins(self):
        data = trace() + struct.pack("<8I", 9, 9 + 50, 0, 1, 2, 3, 4, 5)
        self.assertEqual(dtd.load(data)[1], 100)

    def test_empty(self):
        self.assertEqual(dtd.load(b"")[1:], (None, 0))


class OneFrame(unittest.TestCase):
    def setUp(self):
        self.by_frame = dtd.load(trace())[0]

    def test_only_the_one_frame_change_is_named(self):
        self.assertEqual(dtd.one_frame_draws(self.by_frame, 3), [(2, ["pfloat"])])

    def test_a_lasting_change_isnt(self):
        self.assertEqual((dtd.one_frame_draws(self.by_frame, 2), dtd.one_frame_draws(self.by_frame, 4)), ([], []))

    def test_without_both_neighbours_none(self):
        self.assertIsNone(dtd.one_frame_draws(self.by_frame, 5))
        self.assertIsNone(dtd.one_frame_draws(self.by_frame, 1))

    def test_a_draw_missing_from_a_neighbour_is_skipped(self):
        del self.by_frame[4][2]
        self.assertEqual(dtd.one_frame_draws(self.by_frame, 3), [])


class Main(unittest.TestCase):
    def run_main(self, data, *frames):
        with tempfile.TemporaryDirectory() as d:
            p = os.path.join(d, "draws.bin")
            with open(p, "wb") as f:
                f.write(data)
            out = io.StringIO()
            with mock.patch.object(sys, "argv", ["draw_trace_diff.py", p, *map(str, frames)]), contextlib.redirect_stdout(out):
                dtd.main()
        return out.getvalue().splitlines()

    def test_a_presented_frame_finds_its_render_frame(self):
        lines = self.run_main(trace(), 103)
        self.assertEqual(lines[0], "20 draws in 5 frames; frame offset 100 (CP - render thread)")
        self.assertIn("frame 103 (render frame 3, draws 4/4/4): 1 draws differ only here [(2, ['pfloat'])]", lines)

    def test_differing_draw_counts_are_flagged(self):
        data = trace(frames=[1, 2]) + trace(frames=[3], draws=5) + trace(frames=[4, 5])
        lines = self.run_main(data, 103)
        self.assertTrue(any("draws 4/5/4" in l and "draw counts differ" in l for l in lines), lines)

    def test_empty_trace_and_no_arguments_exit(self):
        with self.assertRaises(SystemExit) as e:
            self.run_main(b"", 1)
        self.assertEqual(e.exception.code, "empty trace")
        with mock.patch.object(sys, "argv", ["draw_trace_diff.py"]), self.assertRaises(SystemExit) as e:
            dtd.main()
        self.assertIn("draw_trace_diff.py <trace>", str(e.exception.code))


if __name__ == "__main__":
    unittest.main()
