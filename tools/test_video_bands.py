#!/usr/bin/env python3
"""Tests for tools/video_bands.py (no game video; skipped without numpy, the end-to-end ones
without ffmpeg):

  python tools/test_video_bands.py
"""
import contextlib, io, os, shutil, subprocess, sys, tempfile, unittest
from unittest import mock

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
try:
    import numpy as np
    import video_bands as vb
except ImportError:
    np = vb = None


def pitch(band=0.0):
    """A 10x10 green pitch whose bottom `band` share of rows is blue."""
    a = np.zeros((10, 10, 3), int)
    a[..., 1], a[..., 2] = 160, 40
    if band:
        a[10 - int(10 * band):, :, 2] = 200
    return a


@unittest.skipIf(vb is None, "needs numpy")
class Scores(unittest.TestCase):
    def test_green_and_purple_shares(self):
        self.assertEqual(vb.scores(pitch()), (1.0, 0.0))
        self.assertEqual(vb.scores(pitch(0.2)), (0.8, 0.2))

    def test_dark_blue_isnt_a_band(self):
        a = pitch()
        a[..., 1], a[..., 2] = 20, 50  # blue above green but under 60
        self.assertEqual(vb.scores(a)[1], 0.0)


@unittest.skipIf(vb is None, "needs numpy")
class Events(unittest.TestCase):
    def test_hits_within_the_gap_are_one_event(self):
        self.assertEqual(vb.events([1, 2, 3, 10, 30, 32]), [[1, 2, 3], [10], [30, 32]])
        self.assertEqual(vb.events([1, 4, 8]), [[1, 4], [8]])

    def test_no_hits_and_a_custom_gap(self):
        self.assertEqual(vb.events([]), [])
        self.assertEqual(vb.events([1, 2, 4], gap=1), [[1, 2], [4]])


@unittest.skipIf(vb is None or not shutil.which("ffmpeg"), "needs numpy and ffmpeg")
class Video(unittest.TestCase):
    """A 30-frame lossless video at the tool's size: green pitch rows 35-75%, a blue band over part
    of the pitch in frames 5, 6 and 20, and frames 25+ a dark cutscene with blue in it."""

    def setUp(self):
        self.t = tempfile.TemporaryDirectory()
        self.addCleanup(self.t.cleanup)
        frames = []
        for n in range(30):
            a = np.zeros((vb.H, vb.W, 3), np.uint8)
            a[...] = (30, 30, 30)
            if n < 25:
                a[int(vb.H * .35):int(vb.H * .75)] = (40, 160, 40)
                if n in (5, 6, 20):
                    a[int(vb.H * .6):int(vb.H * .65), :] = (120, 60, 220)
            else:
                a[...] = (20, 20, 200)
            frames.append(a.tobytes())
        self.video = os.path.join(self.t.name, "v.mkv")
        subprocess.run(["ffmpeg", "-v", "error", "-f", "rawvideo", "-pix_fmt", "rgb24", "-s", f"{vb.W}x{vb.H}",
                        "-r", "30", "-i", "-", "-c:v", "ffv1", "-pix_fmt", "bgr0", self.video],
                       input=b"".join(frames), check=True)

    def test_frame_scores_read_every_frame(self):
        got = list(vb.frame_scores(self.video, 0.35, 0.75))
        self.assertEqual([n for n, _ in got], list(range(30)))
        self.assertEqual(got[0][1], (1.0, 0.0))
        self.assertGreater(got[5][1][1], 0.05)

    def test_main_counts_two_events(self):
        out = io.StringIO()
        with mock.patch.object(sys, "argv", ["video_bands.py", self.video, "--fps", "30"]), contextlib.redirect_stdout(out):
            vb.main()
        lines = out.getvalue().splitlines()
        self.assertEqual(lines[0], "30 frames (1.0 s): 2 band events")
        self.assertEqual([l.split("frames ")[1] for l in lines[1:]], ["5-6", "20-20"])


if __name__ == "__main__":
    unittest.main()
