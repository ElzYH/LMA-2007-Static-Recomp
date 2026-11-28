#!/usr/bin/env python3
"""Tests for tools/ppcdis.py on hand-checked PowerPC encodings (no game data):

  python tools/test_ppcdis.py
"""
import contextlib, io, os, struct, sys, tempfile, unittest
from unittest import mock

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import ppcdis  # noqa: E402

A = 0x82188600


class Dis(unittest.TestCase):
    def check(self, cases):
        for w, want in cases:
            self.assertEqual(ppcdis.dis(w, A), want, f"{w:#010x}")

    def test_immediates(self):
        self.check([(0x3BDEFFFF, "addi r30,r30,-1"), (0x396B0064, "addi r11,r11,100"), (0x38600001, "li r3,1"),
                    (0x3D608270, "lis r11,0x8270"), (0x3C6B0001, "addis r3,r11,0x1"),
                    (0x60000000, "ori r0,r0,0x0"), (0x717F0007, "andi. r31,r11,0x7")])

    def test_compares(self):
        self.check([(0x2F030013, "cmpwi cr6,r3,19"), (0x2B0B0010, "cmplwi cr6,r11,0x10"), (0x2C230000, "cmpdi cr0,r3,0"),
                    (0x7F03F800, "cmpw cr6,r3,r31"), (0x7C0B5040, "cmplw cr0,r11,r10")])

    def test_loads_and_stores(self):
        self.check([(0x9421FF90, "stwu r1,-0x70(r1)"), (0x817F0028, "lwz r11,0x28(r31)"), (0x897F0004, "lbz r11,0x4(r31)"),
                    (0xE97F0008, "ld r11,0x8(r31)"), (0xF821FF81, "stdu r1,-0x80(r1)"), (0xC02B0000, "lfs r1,0x0(r11)")])

    def test_branches(self):
        self.check([(0x4E800020, "blr"), (0x4E800421, "bcctrl 20,0"), (0x4BFFFFF1, f"bl {A - 0x10:#x}"),
                    (0x48000010, f"b {A + 0x10:#x}"), (0x419A0008, f"bc 12,26,{A + 8:#x}"), (0x4082FFF8, f"bc 4,2,{A - 8:#x}")])

    def test_spr_moves(self):
        self.check([(0x7C0802A6, "mflr r0"), (0x7C0803A6, "mtlr r0"), (0x7D6903A6, "mtctr r11")])

    def test_logical_ops_write_ra(self):
        # mr r3,r31 is or r3,r31,r31: rA is the destination, rS the source (the rd field); the
        # operand order here and for cmpw was checked against Ghidra's listing (29 Oct)
        self.check([(0x7FE3FB78, "or r3,r31,r31"), (0x7D6B5038, "and r11,r11,r10"), (0x7C6A5A78, "xor r10,r3,r11"),
                    (0x7C6B5030, "slw r11,r3,r10"), (0x7C6B5430, "srw r11,r3,r10"), (0x7C6B1670, "srawi r11,r3,2")])

    def test_other_x_forms_keep_rd_first(self):
        self.check([(0x7C635A14, "add r3,r3,r11"), (0x7C6B5050, "subf r3,r11,r10"), (0x7D6A582E, "lwzx r11,r10,r11"),
                    (0x7C6B51D6, "mullw r3,r11,r10"), (0x7C6B5396, "x31/459 r3,r11,r10")])

    def test_rlwinm_and_unknowns(self):
        self.check([(0x556B103A, "rlwinm r11,r11,2,0,29"), (0x217C0007, ".long 0x217c0007"), (0x4C000000, "cr-op 0")])


class Main(unittest.TestCase):
    def test_prints_address_word_and_instruction(self):
        with tempfile.TemporaryDirectory() as d:
            p = os.path.join(d, "image.bin")
            with open(p, "wb") as f:
                f.write(bytes(0x10) + struct.pack(">II", 0x7FE3FB78, 0x4E800020))
            out = io.StringIO()
            with mock.patch.object(sys, "argv", ["ppcdis.py", p, "82000010", "82000018"]), contextlib.redirect_stdout(out):
                src = open(os.path.join(HERE, "ppcdis.py")).read()
                exec(compile(src, "ppcdis.py", "exec"), {"__name__": "__main__"})
        self.assertEqual(out.getvalue().splitlines(), ["0x82000010  7fe3fb78  or r3,r31,r31", "0x82000014  4e800020  blr"])


if __name__ == "__main__":
    unittest.main()
