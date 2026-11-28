#!/usr/bin/env python3
"""Tests for tools/audio_check.py: the XMA RIFF header, the comparison and the noise detector, on
synthetic data (no game audio; the numpy parts are skipped without numpy):

  python tools/test_audio_check.py
"""
import os, struct, sys, unittest

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import audio_check  # noqa: E402

np = audio_check.np


class Riff(unittest.TestCase):
    def chunks(self, wav):
        self.assertEqual(wav[:4], b"RIFF")
        self.assertEqual(struct.unpack("<I", wav[4:8])[0], len(wav) - 8)
        self.assertEqual(wav[8:12], b"WAVE")
        out, i = {}, 12
        while i < len(wav):
            tag, size = wav[i:i + 4], struct.unpack("<I", wav[i + 4:i + 8])[0]
            out[tag] = wav[i + 8:i + 8 + size]
            i += 8 + size
        return out

    def test_an_xma2_wave_ffmpeg_can_open(self):
        data = bytes(range(256)) * 16  # two 2048-byte packets
        c = self.chunks(audio_check.riff(data, 2, 48000))
        self.assertEqual(c[b"data"], data)
        tag, ch, rate, bps, align, bits, ext = struct.unpack("<HHIIHHH", c[b"fmt "][:18])
        self.assertEqual((tag, ch, rate, bps, align, bits), (0x166, 2, 48000, 192000, 4, 16))
        self.assertEqual(ext, len(c[b"fmt "]) - 18)
        # XMA2WAVEFORMATEX: one stream, channel mask 3 (front left/right), the whole data as one block (BytesPerBlock)
        streams, mask, _, nbytes = struct.unpack("<HIII", c[b"fmt "][18:32])
        self.assertEqual((streams, mask, nbytes), (1, 3, len(data)))

    def test_mono_gets_the_centre_mask(self):
        c = self.chunks(audio_check.riff(b"\0" * 2048, 1, 24000))
        self.assertEqual(struct.unpack("<HIII", c[b"fmt "][18:32])[1], 4)
        self.assertEqual(struct.unpack("<HHIIHHH", c[b"fmt "][:18])[3:5], (48000, 2))


@unittest.skipIf(np is None, "needs numpy")
class Checks(unittest.TestCase):
    def test_compare_finds_the_first_sample_off_by_more_than_two(self):
        a = np.arange(100, dtype=np.int32)
        b = a.copy()
        b[10] += 2  # within rounding
        self.assertEqual(audio_check.compare(a, b), (2, None))
        b[40] -= 9
        self.assertEqual(audio_check.compare(a, b[:60]), (9, 40))
        self.assertEqual(audio_check.compare(a, b[:0]), (0, None))

    def test_loud_sign_flipping_noise_is_found_and_a_tone_is_not(self):
        rate = 48000
        t = np.arange(rate) / rate
        tone = (8000 * np.sin(2 * np.pi * 440 * t)).astype(np.int32)
        self.assertEqual(audio_check.noise(tone, 1, rate), [])
        screech = tone.copy()
        screech[rate // 2:] = np.where(np.arange(rate - rate // 2) % 2, 9000, -9000)
        hits = audio_check.noise(screech, 1, rate)
        self.assertEqual(round(hits[0][0], 1), 0.5)
        self.assertGreater(hits[0][2], 0.9)
        # a quiet hiss flips sign as often but is not loud
        hiss = np.where(np.arange(rate) % 2, 100, -100).astype(np.int32)
        self.assertEqual(audio_check.noise(hiss, 1, rate), [])

    def test_stereo_checks_the_left_channel(self):
        rate = 48000
        left = np.zeros(rate, dtype=np.int32)
        right = np.where(np.arange(rate) % 2, 9000, -9000).astype(np.int32)
        both = np.stack([left, right], axis=1).reshape(-1)
        self.assertEqual(audio_check.noise(both, 2, rate), [])

    def test_usage(self):
        with self.assertRaises(SystemExit) as e:
            audio_check.main(["audio_check.py"])
        self.assertIn("usage", str(e.exception.code))


if __name__ == '__main__':
    unittest.main()
