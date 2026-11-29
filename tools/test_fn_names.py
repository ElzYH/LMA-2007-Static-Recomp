#!/usr/bin/env python3
"""Tests for tools/fn_names.py on a synthetic Ghidra export (no game data):

  python tools/test_fn_names.py
"""
import os, shutil, sys, tempfile, unittest

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import fn_names  # noqa: E402


class Names(unittest.TestCase):
    def setUp(self):
        self.d = tempfile.mkdtemp()
        self.addCleanup(shutil.rmtree, self.d)
        self.w("functions.tsv", "address\tname\tsize\tcallers\tcallees\n"
               "82000000\tFUN_82000000\t64\t0\t1\n"
               "82000100\tFUN_82000100\t64\t1\t0\n"
               "82000200\tFUN_82000200\t64\t0\t0\n"
               "82000300\tFUN_82000300\t64\t0\t0\n"
               "Stack[-0x10]\tjunk\t0\t0\t0\n")
        self.w("strings.tsv", "address\tlength\tstring\n"
               "83000000\t10\tGP: Error in Club_NameGet - bad id\\n\n"
               "83000100\t10\tC:\\LMA_Manager\\Source\\GameSource\\Game\\MainGame\\Database\\Clubs\\Club.cpp\n"
               "83000200\t10\tGR: Error in World_Dup - NULL\\n\n")
        self.w("xrefs.tsv", "from\tto\ttype\n"
               "82000010\t83000000\tDATA\n"
               "82000014\t83000100\tDATA\n"
               "82000210\t83000200\tDATA\n"
               "82000310\t83000200\tDATA\n"
               "Stack[-0x10]\t83000000\tDATA\n")
        self.w("calls.tsv", "from\tto\n82000000\t82000100\n")

    def w(self, n, t):
        with open(os.path.join(self.d, n), "w") as f:
            f.write(t)

    def test_derive(self):
        names, modules, how = fn_names.derive(*fn_names.load(self.d))
        self.assertEqual(names[0x82000000], "Club_NameGet")
        self.assertEqual(how[0x82000000], "msg")
        self.assertEqual(modules[0x82000000], "Game/MainGame/Database/Clubs/Club")
        # a helper only called from Club.cpp code belongs to it, marked as inferred
        self.assertEqual(modules[0x82000100], "~Game/MainGame/Database/Clubs/Club")
        self.assertEqual(how[0x82000100], "callers")
        # the same message in two functions: both named, flagged shared
        self.assertEqual(names[0x82000200], "World_Dup")
        self.assertEqual(how[0x82000300], "msg-shared")

    def test_main_writes(self):
        out = os.path.join(self.d, "names.tsv")
        self.assertEqual(fn_names.main(["--export", self.d, "--out", out]), 0)
        lines = open(out).read().splitlines()
        self.assertEqual(lines[0], "address\tname\tmodule\thow")
        self.assertIn("82000000\tClub_NameGet\tGame/MainGame/Database/Clubs/Club\tmsg", lines)


if __name__ == "__main__":
    unittest.main()
