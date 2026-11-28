#!/usr/bin/env python3
"""rainbow_frames.py <frames dir> [top=15]: frames where the pitch area (rows 15%-82%) suddenly holds many
saturated non-green hues (a rainbow gradient over the terrain, #540): per frame the share of pixels with
saturation > 0.5 whose hue is outside the green band, and the jump against the previous frame."""
import os, sys


def odd_share(a):
    """An HSV frame's (0..255 channels) share of pitch-area pixels with saturation > 0.5 and a hue
    outside 60..170 degrees."""
    h = a.shape[0]
    pitch = a[int(h * 0.15):int(h * 0.82)]
    hue, sat = pitch[..., 0] / 255.0 * 360.0, pitch[..., 1] / 255.0
    return float(((sat > 0.5) & ((hue < 60) | (hue > 170))).mean())


def jumps(shares, names):
    """[(share, name, jump against the previous frame)], biggest jump first."""
    rows, prev = [], None
    for odd, f in zip(shares, names):
        rows.append((odd, f, 0.0 if prev is None else odd - prev)); prev = odd
    rows.sort(key=lambda r: -r[2])
    return rows


def main(argv):
    if len(argv) < 2:
        sys.exit(__doc__)
    import numpy as np
    from PIL import Image
    d = argv[1]; top = int(argv[2]) if len(argv) > 2 else 15
    names = sorted(x for x in os.listdir(d) if x.endswith('.png'))
    if not names:
        sys.exit(f"{d}: no .png frames")
    shares = [odd_share(np.asarray(Image.open(os.path.join(d, f)).convert('HSV'), dtype=float)) for f in names]
    rows = jumps(shares, names)
    print(f"{len(rows)} frames; median odd-hue share {np.median([r[0] for r in rows]):.3f}")
    print("biggest jumps:", " ".join(f"{f}:+{j:.2f}({o:.2f})" for o, f, j in rows[:top]))


if __name__ == '__main__':
    main(sys.argv)
