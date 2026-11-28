#!/usr/bin/env python3
"""Tests for tools/make_stub_bank.py on a synthetic BG2 archive (no game data):

  python tools/test_make_stub_bank.py
"""
import contextlib, io, os, shutil, struct, sys, tempfile, unittest

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import make_stub_bank  # noqa: E402
from lma_db import Archive  # noqa: E402


def field(name):
    return name.encode().ljust(64, b"\0")


def bg2(path, files, dstart=0x400):
    tbytes = len(files) * 0x108
    table, body = bytearray(), bytearray()
    for name, data in files.items():
        table += name.encode().ljust(0x100, b"\0") + struct.pack(">II", len(body), len(data))
        body += data + b"\0" * (-len(data) % 0x800)
    head = struct.pack(">4sIIII", b"BG2\0", 0x14, tbytes, dstart, len(body)) + table
    with open(path, "wb") as f:
        f.write(head.ljust(dstart, b"\0") + body)


class Fcs16(unittest.TestCase):
    def test_the_x25_check_value(self):
        # CRC-16/X-25 (FCS-16): "123456789" -> 0x906E
        self.assertEqual(make_stub_bank.fcs16(b"123456789"), 0x906E)
        self.assertEqual(make_stub_bank.fcs16(b""), 0)


class Rename(unittest.TestCase):
    def test_every_field_and_the_length_kept(self):
        blob = b"head" + field("Crowd_1") + b"mid" + field("Crowd_1") + b"tail"
        for new in ("Crowd_9", "Cr", "Crowd_Extended_Name"):
            out = make_stub_bank.rename(blob, "Crowd_1", new)
            self.assertEqual(len(out), len(blob), new)
            self.assertEqual(out.count(field(new)), 2, new)
            self.assertTrue(out.endswith(b"tail") and out.startswith(b"head"))

    def test_a_name_inside_another_word_needs_its_nul(self):
        blob = b"Crowd_10\0" + field("Crowd_1")
        out = make_stub_bank.rename(blob, "Crowd_1", "Fans_2")
        self.assertTrue(out.startswith(b"Crowd_10\0"))
        self.assertIn(field("Fans_2"), out)


class Main(unittest.TestCase):
    def test_a_stub_from_a_donor(self):
        d = tempfile.mkdtemp(prefix='stub-bank-')
        self.addCleanup(shutil.rmtree, d)
        xsb = bytearray(b"SDBK" + b"\0" * 4 + field("Crowd_1") + b"\x01\x02\x03")
        xwb = b"WBND" + b"\0" * 8 + field("Crowd_1") + b"waves"
        donor, out = os.path.join(d, "donor.mng"), os.path.join(d, "out.mng")
        bg2(donor, {"Crowd_1.xwb": xwb, "Crowd_1.xsb": bytes(xsb)})
        with contextlib.redirect_stdout(io.StringIO()):
            make_stub_bank.main(donor, "Chants_3", out)
        a = Archive(out)
        self.assertEqual(a.names, ["Chants_3.xwb", "Chants_3.xsb"])
        self.assertEqual(a.files["Chants_3.xwb"], xwb.replace(field("Crowd_1"), field("Chants_3")))
        sb = a.files["Chants_3.xsb"]
        self.assertEqual(len(sb), len(xsb))
        self.assertIn(field("Chants_3"), sb)
        # the checksum at +6 covers everything from +8
        self.assertEqual(struct.unpack_from("<H", sb, 6)[0], make_stub_bank.fcs16(sb[8:]))


if __name__ == '__main__':
    unittest.main()
