"""Scene light to display light. One curve for every shot and both languages."""

import cv2
import numpy as np
import OpenEXR


def read(path):
    """Linear RGB float32 from an EXR written by a stage script."""
    with OpenEXR.File(str(path)) as image:
        parts = image.channels()
        key = "RGB" if "RGB" in parts else "RGBA"
        return parts[key].pixels[..., :3].astype(np.float32)


def curve(x, knee=0.6, white=5.0):
    """A filmic shoulder that leaves midtones alone.

    Values up to the knee pass through unchanged. Above it the curve bends
    toward one and gets there at `white`, so a glint on glass never clips.
    White sets use a high knee to keep paper white. Dark sets use a low one
    to give the highlights more room.
    """
    k = knee
    s = (x - k) / (1 - k)
    m = (white - k) / (1 - k)
    roll = s * (1 + s / (m * m)) / (1 + s)
    return np.where(x <= k, x, k + (1 - k) * np.clip(roll, 0, 1))


def display(rgb, exposure=0.0, knee=0.6, white=5.0, keep=0.75):
    """Roll off by the brightest channel, then let hot colors turn pearly."""
    rgb = np.maximum(rgb, 0) * 2.0**exposure
    peak = rgb.max(-1, keepdims=True)
    hue = rgb * (curve(peak, knee, white) / np.maximum(peak, 1e-6))
    each = curve(rgb, knee, white)
    return encode(keep * hue + (1 - keep) * each)


def encode(x):
    x = np.clip(x, 0, 1)
    return np.where(x <= 0.0031308, 12.92 * x, 1.055 * x ** (1 / 2.4) - 0.055)


def decode(x):
    return np.where(x <= 0.04045, x / 12.92, ((x + 0.055) / 1.055) ** 2.4)


def write(path, srgb, quality=95):
    img = (np.clip(srgb, 0, 1) * 255 + 0.5).astype(np.uint8)[..., ::-1]
    cv2.imwrite(str(path), img, [cv2.IMWRITE_JPEG_QUALITY, quality])


def sheet(paths, out, columns=2, width=960, **kw):
    """Tone map several stills into one contact sheet for review."""
    tiles = []
    for p in paths:
        img = display(read(p), **kw)
        h = round(img.shape[0] * width / img.shape[1])
        tiles.append(cv2.resize(img, (width, h), interpolation=cv2.INTER_AREA))
    while len(tiles) % columns:
        tiles.append(np.zeros_like(tiles[0]))
    rows = [np.hstack(tiles[i : i + columns]) for i in range(0, len(tiles), columns)]
    write(out, np.vstack(rows))
