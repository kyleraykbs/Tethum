#!/usr/bin/env python3
"""Generate resources/frost-grain.rgba.

512×512 tileable RGBA texture used by the blur postprocess:

  R, G: low-frequency signed offsets (surface normals for the refraction)
  B:    fine signed luminance grain
  A:    255

The fields are circular box-blurred white noise, so every channel is tileable.  Deterministic for
a fixed seed; run with `python3 resources/frost-grain.py`.
"""

import random
from pathlib import Path

SIZE = 512
SEED = 0x46726F73  # "Fros"
OUT = Path(__file__).with_suffix(".rgba")


def white_noise(rng):
    return [[rng.random() for _ in range(SIZE)] for _ in range(SIZE)]


def box_blur(field, radius):
    """Circular separable box blur, preserving tileability."""
    if radius <= 0:
        return [row[:] for row in field]

    width = 2 * radius + 1
    horizontal = [[0.0] * SIZE for _ in range(SIZE)]
    for y in range(SIZE):
        row = field[y]
        acc = sum(row[(i - radius) % SIZE] for i in range(width))
        for x in range(SIZE):
            horizontal[y][x] = acc / width
            acc += row[(x + radius + 1) % SIZE] - row[(x - radius) % SIZE]

    out = [[0.0] * SIZE for _ in range(SIZE)]
    for x in range(SIZE):
        acc = sum(horizontal[(i - radius) % SIZE][x] for i in range(width))
        for y in range(SIZE):
            out[y][x] = acc / width
            acc += (
                horizontal[(y + radius + 1) % SIZE][x]
                - horizontal[(y - radius) % SIZE][x]
            )
    return out


def normalize(field, low=0.0, high=1.0):
    values = [v for row in field for v in row]
    lo, hi = min(values), max(values)
    scale = (high - low) / (hi - lo)
    return [[low + (v - lo) * scale for v in row] for row in field]


def mix(a, b, amount):
    return [[a[y][x] * (1.0 - amount) + b[y][x] * amount for x in range(SIZE)] for y in range(SIZE)]


def build():
    rng = random.Random(SEED)
    normal_r = white_noise(rng)
    normal_g = white_noise(rng)
    grain_b = white_noise(rng)

    # 2-4 px correlation gives a sanded surface; the wider octave stops the field from looking
    # like white static while the fine octave keeps individual grains visible.
    normal_r = normalize(mix(box_blur(normal_r, 2), box_blur(normal_r, 9), 0.35), 0.0, 1.0)
    normal_g = normalize(mix(box_blur(normal_g, 2), box_blur(normal_g, 9), 0.35), 0.0, 1.0)
    grain_b = normalize(mix(box_blur(grain_b, 0), box_blur(grain_b, 4), 0.4), 0.0, 1.0)

    # Low contrast on the normal offsets (they are displacement, not colour) and full contrast on
    # the luminance channel.
    pixels = bytearray(SIZE * SIZE * 4)
    i = 0
    for y in range(SIZE):
        for x in range(SIZE):
            r = 0.5 + (normal_r[y][x] - 0.5) * 0.55
            g = 0.5 + (normal_g[y][x] - 0.5) * 0.55
            b = grain_b[y][x]
            pixels[i] = round(r * 255.0)
            pixels[i + 1] = round(g * 255.0)
            pixels[i + 2] = round(b * 255.0)
            pixels[i + 3] = 255
            i += 4

    OUT.write_bytes(pixels)
    print(f"wrote {OUT} ({len(pixels)} bytes)")


if __name__ == "__main__":
    build()