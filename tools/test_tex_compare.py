#!/usr/bin/env python3
"""Tests for tools/tex_compare.py on synthetic LMA_TEX_LOG lines (no game data):

  python tools/test_tex_compare.py
"""
import contextlib, io, os, shutil, sys, tempfile, unittest

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import tex_compare  # noqa: E402


def line(gen, addr, h, wh='128x128', fmt=18):
    # the line raster.rs writes today (#166, then swz/packed/d4/d5)
    return f"{gen} {addr} {wh} fmt {fmt} {h} swz 1 packed false d4 00000000 d5 00000000\n"


class Load(unittest.TestCase):
    def test_todays_lines_with_their_extra_fields(self):
        # the six-field unpack raised ValueError on every line raster.rs writes now
        d = tex_compare.load([line(3, '0x1a000000', 'aa'), line(9, '0x1a000000', 'bb')])
        self.assertEqual(dict(d), {('0x1a000000', '128x128', '18'): [(3, 'aa'), (9, 'bb')]})

    def test_the_original_six_fields_still_load(self):
        d = tex_compare.load(["5 0x1b000000 64x32 fmt 6 cc\n"])
        self.assertEqual(dict(d), {('0x1b000000', '64x32', '6'): [(5, 'cc')]})

    def test_other_lines_are_skipped(self):
        d = tex_compare.load(["\n", "tex log: started\n", "x 0x1 1x1 fmt 2 dd\n"])
        self.assertEqual(dict(d), {})


class Compare(unittest.TestCase):
    def test_static_textures_and_runs_that_differ(self):
        ref = tex_compare.load([line(1, '0xa', 'aa'), line(2, '0xa', 'aa'),   # static
                                line(1, '0xb', 'bb'), line(2, '0xb', 'b2')])  # changes: never flagged
        static = tex_compare.static_of(ref)
        self.assertEqual(static, {('0xa', '128x128', '18'): 'aa'})
        run = tex_compare.load([line(4, '0xa', 'aa'), line(7, '0xa', 'zz'), line(8, '0xa', 'yy'),
                                line(4, '0xb', 'b3'), line(4, '0xc', 'cc')])
        self.assertEqual(tex_compare.differing(static, run), [(('0xa', '128x128', '18'), 2, 4)])

    def test_same_address_other_size_is_another_texture(self):
        static = tex_compare.static_of(tex_compare.load([line(1, '0xa', 'aa')]))
        run = tex_compare.load([line(1, '0xa', 'zz', wh='64x64')])
        self.assertEqual(tex_compare.differing(static, run), [])


class Main(unittest.TestCase):
    def setUp(self):
        self.d = tempfile.mkdtemp(prefix='tex-compare-')
        self.addCleanup(shutil.rmtree, self.d)

    def write(self, name, lines):
        p = os.path.join(self.d, name)
        with open(p, 'w') as f:
            f.writelines(lines)
        return p

    def test_exit_code_and_report(self):
        ref = self.write('ref.log', [line(1, '0xa', 'aa')])
        same = self.write('same.log', [line(2, '0xa', 'aa')])
        diff = self.write('diff.log', [line(2, '0xa', 'zz')])
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            self.assertEqual(tex_compare.main(['tex_compare.py', ref, same]), 0)
            self.assertEqual(tex_compare.main(['tex_compare.py', ref, diff]), 1)
        text = out.getvalue()
        self.assertIn(f"{same}: 1 textures, 0 static in the reference but different here", text)
        self.assertIn("   0xa 128x128 fmt 18: 1 other content(s)", text)

    def test_usage_without_logs(self):
        with self.assertRaises(SystemExit) as e:
            tex_compare.main(['tex_compare.py', 'ref.log'])
        self.assertIn('ref.log run.log', str(e.exception.code))


if __name__ == '__main__':
    unittest.main()
