#!/usr/bin/env python3
"""Tests for tools/seam_frames.py, tear_frames.py and rainbow_frames.py on synthetic frames (no game
data; skipped without numpy and Pillow):

  python tools/test_frame_tools.py
"""
import contextlib, io, os, shutil, sys, tempfile, unittest

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import rainbow_frames, seam_frames, tear_frames  # noqa: E402

try:
    import numpy as np
    from PIL import Image
except ImportError:
    np = None


@unittest.skipIf(np is None, "needs numpy and Pillow")
class Seam(unittest.TestCase):
    def test_a_step_at_the_seam_row_scores_high(self):
        a = np.full((720, 16), 100.0)
        a[384:] = 160.0  # a hard edge exactly at row 384
        flat = np.tile(np.linspace(0, 200, 720)[:, None], (1, 16))  # a smooth gradient: no seam
        self.assertGreater(seam_frames.seam(a), 1000)
        self.assertLess(seam_frames.seam(flat), 1.5)

    def test_the_seam_row_scales_with_the_height(self):
        a = np.full((360, 8), 50.0)
        a[192:] = 90.0  # 384/720 of 360
        self.assertGreater(seam_frames.seam(a), 1000)

    def test_an_empty_folder_says_so(self):
        d = tempfile.mkdtemp(prefix='seam-')
        self.addCleanup(shutil.rmtree, d)
        # rows[0] on no frames raised IndexError
        with self.assertRaises(SystemExit) as e:
            seam_frames.main(['seam_frames.py', d])
        self.assertIn('no .png frames', str(e.exception.code))


@unittest.skipIf(np is None, "needs numpy and Pillow")
class Tear(unittest.TestCase):
    def frames(self, top, bottom):
        """Frames 720x8 whose halves have the given levels."""
        out = []
        for t, b in zip(top, bottom):
            a = np.empty((720, 8))
            a[:384], a[384:] = t, b
            out.append(a)
        return out

    def test_a_half_left_behind_while_the_scene_moves(self):
        # frame 1's top still shows frame 0; its bottom moved on; the top moves from 0 to 2
        imgs = self.frames([0, 0, 40], [0, 30, 60])
        hits = tear_frames.torn(imgs, ['f0', 'f1', 'f2'])
        self.assertEqual([h[1] for h in hits], ['f1'])
        self.assertAlmostEqual(hits[0][0], 30 / 0.5)

    def test_a_static_half_and_a_cut_are_not_tears(self):
        static_top = self.frames([5, 5, 5], [0, 30, 60])  # the top never moves: not left behind
        cut = self.frames([0, 50, 90], [0, 50, 90])       # both halves jump: a cut or a fade
        self.assertEqual(tear_frames.torn(static_top, ['a', 'b', 'c']), [])
        self.assertEqual(tear_frames.torn(cut, ['a', 'b', 'c']), [])


@unittest.skipIf(np is None, "needs numpy and Pillow")
class Rainbow(unittest.TestCase):
    def hsv(self, hue_deg, sat, h=100, w=10):
        a = np.zeros((h, w, 3))
        a[..., 0], a[..., 1], a[..., 2] = hue_deg / 360 * 255, sat * 255, 200
        return a

    def test_green_or_grey_pitch_is_not_odd_and_red_is(self):
        self.assertEqual(rainbow_frames.odd_share(self.hsv(110, 0.8)), 0.0)  # saturated green
        self.assertEqual(rainbow_frames.odd_share(self.hsv(0, 0.2)), 0.0)    # unsaturated red
        self.assertEqual(rainbow_frames.odd_share(self.hsv(0, 0.8)), 1.0)    # saturated red

    def test_only_the_pitch_rows_count(self):
        a = self.hsv(110, 0.8)
        a[:15, :, 0] = 0  # the top 15% red (the stands): outside the pitch band
        self.assertEqual(rainbow_frames.odd_share(a), 0.0)

    def test_jumps_biggest_first(self):
        rows = rainbow_frames.jumps([0.1, 0.1, 0.6, 0.2], ['a', 'b', 'c', 'd'])
        self.assertEqual(rows[0][1], 'c')
        self.assertAlmostEqual(rows[0][2], 0.5)
        self.assertEqual(rows[-1][1], 'd')

    def test_main_on_png_files(self):
        d = tempfile.mkdtemp(prefix='rainbow-')
        self.addCleanup(shutil.rmtree, d)
        for name, rgb in (('f0.png', (40, 160, 40)), ('f1.png', (220, 30, 30))):
            Image.new('RGB', (20, 20), rgb).save(os.path.join(d, name))
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            rainbow_frames.main(['rainbow_frames.py', d])
        self.assertIn('biggest jumps: f1.png:+1.00(1.00)', out.getvalue())


if __name__ == '__main__':
    unittest.main()
