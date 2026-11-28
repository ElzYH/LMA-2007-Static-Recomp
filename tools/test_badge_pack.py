#!/usr/bin/env python3
"""Tests for tools/badge_pack.py's choice of logos (a fake pack zip; the fitting and the .tm2
encoding, which need Pillow or sips and the game's Badge.mng, are stubbed; no game files):

  python tools/test_badge_pack.py
"""
import contextlib, io, os, shutil, sys, tempfile, unittest, zipfile

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import badge_pack  # noqa: E402


class ChooseLogos(unittest.TestCase):
    def setUp(self):
        self.d = tempfile.mkdtemp()
        self.pack = os.path.join(self.d, 'pack.zip')
        with zipfile.ZipFile(self.pack, 'w') as z:
            for uid in ('5', '1098', '1568'):
                z.writestr(f'FMG/Clubs/Normal/Normal/{uid}.png', f'pack {uid}')
        self.clubs = os.path.join(self.d, 'clubs_fm.csv')
        open(self.clubs, 'w', encoding='utf-8').write(
            'id,name_E,fm_uid\n1,Arsenal,5\n200,AC Milan,1098\n117,Celtic,1568\n9,Nowhere FC,77\n')
        self.out = os.path.join(self.d, 'badges')
        os.makedirs(self.out)
        # a badge from an earlier run with the wrong logo
        open(os.path.join(self.out, 'ACMilan.tm2'), 'w').write('old')
        self.saved = (badge_pack.scale, badge_pack.badge_tm2.encode)
        # stubs: the "fitted" PNG and the .tm2 carry the source logo's text
        badge_pack.scale = lambda src, dst, size=128: shutil.copyfile(src, dst)
        badge_pack.badge_tm2.encode = lambda png, tm2, template: shutil.copyfile(png, tm2)

    def tearDown(self):
        badge_pack.scale, badge_pack.badge_tm2.encode = self.saved
        shutil.rmtree(self.d)

    def run_pack(self, *extra):
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            badge_pack.main([self.pack, self.clubs, self.out, '--folder', 'Clubs/Normal/Normal', *extra])
        return out.getvalue()

    def badge(self, key):
        p = os.path.join(self.out, key + '.tm2')
        return open(p).read() if os.path.exists(p) else None

    def test_wrong_logos_are_skipped_and_their_old_badge_removed(self):
        text = self.run_pack()
        self.assertEqual(self.badge('Arsenal'), 'pack 5')
        self.assertIsNone(self.badge('ACMilan'), "the earlier run's wrong badge is removed")
        self.assertIsNone(self.badge('Celtic'))
        self.assertIn('1 badges written', text)
        self.assertIn('1 clubs without a logo', text)  # Nowhere FC
        self.assertIn('2 skipped', text)
        self.assertIn("Hapoel Holon's crest", text)

    def test_logo_option_gives_the_right_one(self):
        right = os.path.join(self.d, 'milan.png')
        open(right, 'w').write('the right Milan')
        text = self.run_pack('--logo', '1098=' + right)
        self.assertEqual(self.badge('ACMilan'), 'the right Milan')
        self.assertIsNone(self.badge('Celtic'))
        self.assertIn('2 badges written', text)
        self.assertIn('1 skipped', text)


if __name__ == '__main__':
    unittest.main()
