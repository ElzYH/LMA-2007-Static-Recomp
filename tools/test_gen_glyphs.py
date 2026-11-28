#!/usr/bin/env python3
"""Tests for tools/gen_glyphs.py: it still draws the committed lma-rs/assets/glyphs sets (pixel
for pixel; other files byte for byte), and its PNGs are valid 64x64 RGBA images:

  python tools/test_gen_glyphs.py
"""
import os, shutil, struct, subprocess, sys, tempfile, unittest, zlib

HERE = os.path.dirname(os.path.abspath(__file__))
ASSETS = os.path.join(os.path.dirname(HERE), 'lma-rs', 'assets', 'glyphs')


def generate(out, kind):
    args = [sys.executable, os.path.join(HERE, 'gen_glyphs.py'), out] + (['--set', kind] if kind != 'ps5' else [])
    subprocess.run(args, check=True, capture_output=True)


def chunks(png):
    assert png[:8] == b'\x89PNG\r\n\x1a\n'
    i, out = 8, []
    while i < len(png):
        n, = struct.unpack('>I', png[i:i + 4])
        tag, body, crc = png[i + 4:i + 8], png[i + 8:i + 8 + n], struct.unpack('>I', png[i + 8 + n:i + 12 + n])[0]
        out.append((tag, body, crc == zlib.crc32(tag + body) & 0xffffffff))
        i += 12 + n
    return out


class Glyphs(unittest.TestCase):
    def setUp(self):
        self.d = tempfile.mkdtemp(prefix='glyphs-')
        self.addCleanup(shutil.rmtree, self.d)

    def check_set(self, kind):
        out = os.path.join(self.d, kind)
        generate(out, kind)
        committed = sorted(os.listdir(os.path.join(ASSETS, kind)))
        self.assertEqual(sorted(os.listdir(out)), committed)
        for name in committed:
            with open(os.path.join(ASSETS, kind, name), 'rb') as a, open(os.path.join(out, name), 'rb') as b:
                a, b = a.read(), b.read()
            if name.endswith('.png'):
                # the pixels and the header, not the deflate bytes: zlib builds (the PC's Python,
                # zlib-ng) may compress the same pixels differently
                a, b = [[(t, zlib.decompress(body) if t == b'IDAT' else body) for t, body, _ in chunks(x)] for x in (a, b)]
            else:
                # text: a CRLF checkout (core.autocrlf on the PC) is the same file
                a, b = a.replace(b'\r\n', b'\n'), b.replace(b'\r\n', b'\n')
            self.assertEqual(a, b, f'{kind}/{name} differs from the committed file: regenerate and commit both')

    def test_the_ps5_set_is_what_is_committed(self):
        self.check_set('ps5')

    def test_the_keyboard_set_is_what_is_committed(self):
        self.check_set('keyboard')

    def test_valid_64x64_rgba_pngs_with_ink_in_the_top_left(self):
        generate(self.d, 'ps5')
        for name in sorted(os.listdir(self.d)):
            if not name.endswith('.png'):
                continue
            with open(os.path.join(self.d, name), 'rb') as f:
                c = chunks(f.read())
            self.assertEqual([t for t, _, _ in c], [b'IHDR', b'IDAT', b'IEND'], name)
            self.assertTrue(all(ok for _, _, ok in c), f'{name}: bad CRC')
            self.assertEqual(struct.unpack('>IIBBBBB', c[0][1]), (64, 64, 8, 6, 0, 0, 0), name)
            raw = zlib.decompress(c[1][1])
            self.assertEqual(len(raw), 64 * (1 + 64 * 4), name)
            rows = [raw[y * 257 + 1:(y + 1) * 257] for y in range(64)]
            alpha = [[r[x * 4 + 3] for x in range(64)] for r in rows]
            # the 360 glyphs sit in the top-left 34x34 (the stick icon spans the width): ink there, none past 40
            self.assertTrue(any(a for row in alpha[:34] for a in row[:34]), name)
            self.assertFalse(any(a for row in alpha for a in row[40:]), name)
            self.assertFalse(any(a for row in alpha[40:] for a in row), name)


if __name__ == '__main__':
    unittest.main()
