"""The loops that touch every pixel of every frame, compiled.

Numpy walks over a frame once for every operation and fetches all of it from
main memory each time. With twenty frames in the works at once, memory is
what everybody waits for. Here a pixel is loaded once and leaves finished.
"""

import numpy as np
from numba import njit

# The sRGB curve as a table, read with linear interpolation.
_x = np.linspace(0, 1, 1 << 16)
SRGB = np.where(_x <= 0.0031308, 12.92 * _x, 1.055 * _x ** (1 / 2.4) - 0.055).astype(np.float32)

# Two tiles of noise, one with a bell curve and one flat. Every frame reads
# them from another corner, which is random enough for a whisper of grain.
SIDE = 1024
_rng = np.random.default_rng(1)
BELL = _rng.standard_normal((SIDE, SIDE), np.float32)
FLAT = _rng.random((SIDE, SIDE), np.float32) - 0.5


@njit(cache=True, fastmath=True)
def _sparks(rgb, over, out):
    """What is bright enough to scatter in the lens, at half the size."""
    for j in range(out.shape[0]):
        for i in range(out.shape[1]):
            r = g = b = np.float32(0)
            for y in (2 * j, 2 * j + 1):
                for x in (2 * i, 2 * i + 1):
                    p, q, s = rgb[y, x, 0], rgb[y, x, 1], rgb[y, x, 2]
                    leak = min(max((max(p, q, s) - over) / (2 * over), 0), 1)
                    leak = 0.25 * leak * leak * (3 - 2 * leak)
                    r += leak * min(p, 24)
                    g += leak * min(q, 24)
                    b += leak * min(s, 24)
            out[j, i, 0], out[j, i, 1], out[j, i, 2] = r, g, b


def sparks(rgb, over):
    out = np.empty((rgb.shape[0] // 2, rgb.shape[1] // 2, 3), np.float32)
    _sparks(rgb, np.float32(over), out)
    return out


@njit(cache=True, fastmath=True)
def _shoulder(x, knee, span):
    if x <= knee:
        return x
    s = (x - knee) / (1 - knee)
    return knee + (1 - knee) * min(s * (1 + s / span) / (1 + s), 1)


@njit(cache=True, fastmath=True)
def _develop(rgb, halo, glow, shade, gain, knee, span, keep, table, out):
    h, w = rgb.shape[:2]
    last = len(table) - 2
    for y in range(h):
        dy = ((y + 0.5) / h - 0.5) ** 2
        for x in range(w):
            r = max(rgb[y, x, 0] + glow * halo[y, x, 0], 0)
            g = max(rgb[y, x, 1] + glow * halo[y, x, 1], 0)
            b = max(rgb[y, x, 2] + glow * halo[y, x, 2], 0)
            d = 2 * (((x + 0.5) / w - 0.5) ** 2 + dy)
            level = gain * (1 - shade * d * d * (3 - 2 * d))
            r, g, b = r * level, g * level, b * level
            peak = max(r, g, b)
            hue = _shoulder(peak, knee, span) / max(peak, 1e-6)
            for k, c in enumerate((r, g, b)):
                v = keep * c * hue + (1 - keep) * _shoulder(c, knee, span)
                t = min(max(v, 0), 1) * (last + 1)
                i = min(int(t), last)
                out[y, x, k] = table[i] + (t - i) * (table[i + 1] - table[i])


def develop(rgb, halo=None, glow=0.0, shade=0.0, exposure=0.0, knee=0.6, white=5.0, keep=0.75):
    """Scene light to display values: scattered light on top, darker corners,
    then a filmic shoulder that leaves the midtones alone.

    Values up to the knee pass through unchanged. Above it the curve bends
    toward one and gets there at `white`, so a glint on glass never clips.
    White sets use a high knee to keep paper white. Dark sets use a low one
    to give the highlights more room. The brightest channel decides how far
    a color rolls off, and the rest of `keep` lets hot colors turn pearly.
    """
    out = np.empty(rgb.shape, np.float32)
    span = ((white - knee) / (1 - knee)) ** 2
    _develop(rgb, rgb if halo is None else halo, 0.0 if halo is None else glow, shade, 2.0**exposure, knee, span, keep, SRGB, out)
    return out


@njit(cache=True, fastmath=True)
def _lay(img, page, light):
    h, w = img.shape[:2]
    written = page.shape[0] == h
    for y in range(h):
        for x in range(w):
            cover = page[y, x, 3] if written else 0
            for k in range(3):
                v = min(max(img[y, x, k], 0), 1)
                if cover:
                    v = min(v * (1 - cover / 255) + page[y, x, k] / 255, 1)
                img[y, x, k] = 1 - (1 - v) * light


NOTHING = np.zeros((1, 1, 4), np.uint8)


def lay(img, page=None, light=1.0):
    """Put a page of type on a picture, in place. `light` below one fades
    the whole frame toward white."""
    _lay(img, NOTHING if page is None else page, light)
    return img


@njit(cache=True, fastmath=True)
def _planes(img, bell, flat, at, top, grain, luma, u, v):
    side = bell.shape[0] - 1
    for j in range(0, img.shape[0], 2):
        for i in range(0, img.shape[1], 2):
            cb = cr = 0.0
            for y in (j, j + 1):
                for x in (i, i + 1):
                    r, g, b = img[y, x, 0], img[y, x, 1], img[y, x, 2]
                    n = grain * bell[(y + at[0]) & side, (x + at[1]) & side]
                    n = (16 + 219 * (0.2126 * r + 0.7152 * g + 0.0722 * b + n)) * top + flat[(y + at[2]) & side, (x + at[3]) & side]
                    luma[y, x] = int(min(max(n + 0.5, 16 * top), 235 * top))
                    cb += -0.114572 * r - 0.385428 * g + 0.5 * b
                    cr += 0.5 * r - 0.454153 * g - 0.045847 * b
            y, x = j // 2, i // 2
            cb = (128 + 56 * cb) * top + flat[(y + at[4]) & side, (x + at[5]) & side]
            cr = (128 + 56 * cr) * top + flat[(y + at[6]) & side, (x + at[7]) & side]
            u[y, x] = int(min(max(cb + 0.5, 16 * top), 240 * top))
            v[y, x] = int(min(max(cr + 0.5, 16 * top), 240 * top))


def planes(img, bits, seed):
    """Rec.709 in limited range: Y, and U and V at half the size.

    A whisper of noise, finer than one step of the output, keeps slow
    gradients from breaking into bands."""
    kind = np.uint8 if bits == 8 else np.uint16
    h, w = img.shape[:2]
    y, u, v = np.empty((h, w), kind), np.empty((h // 2, w // 2), kind), np.empty((h // 2, w // 2), kind)
    at = np.random.default_rng(seed).integers(0, SIDE, 8)
    _planes(img, BELL, FLAT, at, float(1 << (bits - 8)), 0.75 / 255, y, u, v)
    return y, u, v


def warm():
    """Compile once, before many processes want to do it at the same time."""
    dot = np.zeros((4, 4, 3), np.float32)
    sparks(dot, 1.0)
    lay(develop(dot, dot), np.zeros((4, 4, 4), np.uint8))
    for bits in (8, 10):
        planes(dot, bits, 0)
