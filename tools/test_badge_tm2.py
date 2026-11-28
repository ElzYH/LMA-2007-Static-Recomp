#!/usr/bin/env python3
"""Tests for tools/badge_tm2.py's encoder and decoder on a synthetic Badge.mng (no game files; its
own `selftest` needs the disc's Badge.mng, so CI never ran it):

  python tools/test_badge_tm2.py
"""
import os, shutil, struct, sys, tempfile, unittest

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import badge_tm2 as bt  # noqa: E402

W, H, SIZE = bt.W, bt.H, bt.SIZE


def archive(named):
    """A .mng with the layout entries() reads: table size at 8, data start at 12, 0x108-byte
    entries (name, offset, size) from 0x14."""
    table = 0x108 * len(named)
    ds = 0x14 + table
    head = bytearray(ds)
    struct.pack_into('>II', head, 8, table, ds)
    data, off = b'', 0
    for i, (name, body) in enumerate(named.items()):
        at = 0x14 + i * 0x108
        head[at:at + len(name)] = name.encode()
        struct.pack_into('>II', head, at + 0x100, off, len(body))
        data += body
        off += len(body)
    return bytes(head) + data


class Badges(unittest.TestCase):
    def setUp(self):
        self.d = tempfile.mkdtemp()
        self.addCleanup(shutil.rmtree, self.d)
        # a retail-shaped entry: a recognisable header, then zeros
        self.header = b'TIM2\x04' + bytes(range(0x100 - 5))
        self.template = self.path('Badge.mng')
        with open(self.template, 'wb') as f:
            f.write(archive({'Retail': self.header + bytes(SIZE - 0x100)}))

    def path(self, name):
        return os.path.join(self.d, name)

    def png(self, name, rows):
        p = self.path(name)
        bt.write_png(p, W, len(rows), rows)
        return p

    def test_swizzle_is_the_ps2_clut_order(self):
        self.assertEqual(sorted(bt.swizzle(i) for i in range(256)), list(range(256)))
        self.assertEqual([bt.swizzle(i) for i in (0, 7, 8, 15, 16, 23, 24, 31, 32, 40)], [0, 7, 16, 23, 8, 15, 24, 31, 32, 48])

    def test_a_many_coloured_crest_fills_the_palette_and_leaves_the_bottom_clear(self):
        rows = [[(x * 2 % 256, y * 2 % 256, (x + y) % 256, 255 if (x - 64) ** 2 + (y - 64) ** 2 < 60 ** 2 else 0) for x in range(W)] for y in range(W)]
        out = self.path('g.tm2')
        bt.encode(self.png('g.png', rows), out, self.template)
        t = open(out, 'rb').read()
        self.assertEqual(len(t), SIZE)
        self.assertEqual(t[:0x100], self.header, 'the header is the template entry\'s')
        pix, clut = t[0x100:0x100 + W * H], t[-1024:]
        self.assertGreaterEqual(len(set(pix[:W * W])), 200)
        bottom = set(pix[W * W:])
        self.assertEqual(len(bottom), 1)
        self.assertEqual(clut[bt.swizzle(next(iter(bottom))) * 4 + 3], 0, 'the rows under the crest are transparent')

    def test_an_opaque_256_colour_picture_still_gets_a_transparent_entry(self):
        rows = [[(x, y, (x * y) % 256, 255) for x in range(W)] for y in range(W)]
        out = self.path('o.tm2')
        bt.encode(self.png('o.png', rows), out, self.template)
        t = open(out, 'rb').read()
        clut, bottom = t[-1024:], set(t[0x100 + W * W:0x100 + W * H])
        self.assertEqual(len(bottom), 1)
        self.assertEqual(clut[bt.swizzle(next(iter(bottom))) * 4 + 3], 0)

    def test_a_few_coloured_crest_round_trips(self):
        colours = [(200, 0, 0, 255), (0, 0, 200, 255), (255, 255, 255, 255), (0, 0, 0, 0)]
        rows = [[colours[(x // 16 + y // 16) % 4] for x in range(W)] for y in range(W)]
        tm2 = self.path('c.tm2')
        bt.encode(self.png('c.png', rows), tm2, self.template)
        clut = open(tm2, 'rb').read()[-1024:]
        self.assertEqual(sorted({clut[i * 4 + 3] for i in range(256)}), [0, 128], 'alpha is stored as 0..128')
        mng = self.path('c.mng')
        with open(mng, 'wb') as f:
            f.write(archive({'Other': bytes(SIZE), 'Crest': open(tm2, 'rb').read()}))
        out = self.path('back.png')
        bt.decode(mng, 'Crest', out)
        w, h, px = bt.read_png(out)
        self.assertEqual((w, h), (W, W))
        self.assertEqual(px, rows, 'alpha 255 is stored as 128 and read back as 255')

    def test_a_full_texture_png_is_accepted_and_other_sizes_refused(self):
        rows = [[(9, 9, 9, 255 if y < 200 else 0) for x in range(W)] for y in range(H)]
        out = self.path('full.tm2')
        bt.encode(self.png('full.png', rows), out, self.template)
        self.assertEqual(len(open(out, 'rb').read()), SIZE)
        with self.assertRaises(AssertionError):
            bt.encode(self.png('small.png', rows[:64]), self.path('x.tm2'), self.template)


if __name__ == '__main__':
    unittest.main()
