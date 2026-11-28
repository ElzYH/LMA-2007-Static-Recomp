#!/usr/bin/env python3
"""Tests for tools/fm_skin.py's anchor reading and export writing (no FM save, no fmsave):

  python tools/test_fm_skin.py
"""
import csv, os, shutil, sys, tempfile, unittest

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import fm_skin  # noqa: E402


def db_with(anchor_bytes, size=64):
    """A game database: at each anchor, bytes +5..+8 = (hair type, hair colour, hair length, skin)."""
    db = bytearray(size)
    for a, (kind, colour, length, tone) in anchor_bytes.items():
        db[a + 5], db[a + 6], db[a + 7], db[a + 8] = kind, colour, length, tone
    return bytes(db)


class Appearance(unittest.TestCase):
    def test_the_bytes_after_each_anchor(self):
        db = db_with({4: (2, 12, 1, 14), 30: (0, 7, 3, 2)})
        # records start at 0 (uid 100) and 20 (uid 200)
        look = fm_skin.appearance(db, [30, 4], [0, 20], [100, 200])
        self.assertEqual(look, {100: (14, 12, 2, 1), 200: (2, 7, 0, 3)})

    def test_a_players_first_anchor_wins(self):
        db = db_with({4: (2, 12, 1, 14), 10: (0, 1, 1, 1)})
        self.assertEqual(fm_skin.appearance(db, [10, 4], [0], [100]), {100: (14, 12, 2, 1)})


class Export(unittest.TestCase):
    def setUp(self):
        self.d = tempfile.mkdtemp(prefix='fm-skin-')
        self.addCleanup(shutil.rmtree, self.d)

    def test_columns_added_and_out_of_range_values_blank(self):
        src = os.path.join(self.d, 'players.csv')
        with open(src, 'w', encoding='utf-8-sig', newline='') as f:
            csv.writer(f).writerows([['name', 'uid'], ['Saka', '100'], ['Odegaard', '200'], ['Nobody', '300'], ['Blank', '']])
        look = {100: (14, 12, 2, 1), 200: (25, 41, 21, 21)}
        out = os.path.join(self.d, 'out.csv')
        self.assertEqual(fm_skin.write_export(src, out, look), 4)
        with open(out, encoding='utf-8', newline='') as f:
            rows = list(csv.reader(f))
        self.assertEqual(rows[0], ['name', 'uid', 'skin_tone', 'hair_colour', 'hair_type', 'hair_length'])
        self.assertEqual(rows[1], ['Saka', '100', '14', '12', '2', '1'])
        # every value past its range is left empty, as is a player without an anchor or a uid
        self.assertEqual(rows[2], ['Odegaard', '200', '', '', '', ''])
        self.assertEqual(rows[3], ['Nobody', '300', '', '', '', ''])
        self.assertEqual(rows[4], ['Blank', '', '', '', '', ''])

    def test_range_edges(self):
        self.assertEqual(fm_skin.cells({1: (20, 40, 20, 20)}, '1'), [20, 40, 20, 20])
        self.assertEqual(fm_skin.cells({1: (0, 0, 0, 0)}, '1'), [0, 0, 0, 0])


if __name__ == '__main__':
    unittest.main()
