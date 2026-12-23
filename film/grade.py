"""The lens and the print: from scene light to the picture on screen.

Every shot gets its look here, so test sheets, proofs and the final cut all
show the same image. A look is a set of numbers, or several sets with frame
numbers when a shot moves between day and night.
"""

import cv2
import numpy as np

import plan
import tone

# knee: where the highlights start to roll off (see film/tone.py)
# glow, over: strength of the bloom and the light level where it begins
# shade: how much the corners fall off
DAY = dict(knee=0.86, glow=0.10, over=1.05, shade=0.0, lift=0.0)
NIGHT = dict(knee=0.60, glow=0.34, over=0.30, shade=0.22, lift=0.0)
HUSH = dict(knee=0.70, glow=0.26, over=0.42, shade=0.25, lift=0.10)

LOOKS = {
    "ask": [(0, dict(NIGHT, glow=0.24, over=0.55))],
    "prism": [(0, NIGHT)],
    "esc": [(30, DAY), (64, HUSH)],
    "done": [(0, HUSH), (26, DAY)],
    "craft": [(0, NIGHT)],
}


def look(shot, frame):
    keys = LOOKS.get(shot, [(0, DAY)])
    at = [k[0] for k in keys]
    return {name: float(np.interp(frame, at, [k[1][name] for k in keys])) for name in DAY}


def bloom(rgb, over):
    """Light that scatters inside the lens: four soft copies, each wider and
    fainter than the one before. Only what is brighter than `over` leaks."""
    peak = rgb.max(-1, keepdims=True)
    leak = np.clip((peak - over) / (2.0 * over), 0, 1)
    src = np.minimum(rgb, 24.0) * leak * leak * (3 - 2 * leak)
    h, w = rgb.shape[:2]
    small = cv2.resize(src, (w // 2, h // 2), interpolation=cv2.INTER_AREA)
    out = np.zeros_like(small)
    k = h / 1440
    for sigma, share in ((3, 0.42), (9, 0.28), (26, 0.19), (76, 0.11)):
        s, layer = sigma * k, small
        step = max(1, int(s // 5))
        if step > 1:
            layer = cv2.resize(small, (small.shape[1] // step, small.shape[0] // step), interpolation=cv2.INTER_AREA)
        layer = cv2.GaussianBlur(layer, (0, 0), s / step)
        if step > 1:
            layer = cv2.resize(layer, (small.shape[1], small.shape[0]), interpolation=cv2.INTER_LINEAR)
        out += share * layer
    return cv2.resize(out, (w, h), interpolation=cv2.INTER_LINEAR)


_corner = {}


def corner(shape):
    """Distance from the middle, 0 to 1 in the corners."""
    if shape not in _corner:
        h, w = shape
        y, x = np.mgrid[0:h, 0:w].astype(np.float32)
        _corner[shape] = ((((x + 0.5) / w - 0.5) ** 2 + ((y + 0.5) / h - 0.5) ** 2) * 2)[..., None]
    return _corner[shape]


def develop(rgb, shot, frame):
    """Linear scene light to display values between 0 and 1."""
    g = look(shot, frame)
    if g["glow"]:
        rgb = rgb + g["glow"] * bloom(rgb, g["over"])
    if g["shade"]:
        d = corner(rgb.shape[:2])
        rgb = rgb * (1 - g["shade"] * d * d * (3 - 2 * d))
    return tone.display(rgb, exposure=g["lift"], knee=g["knee"]).astype(np.float32)


def still(path, shot, frame=None):
    return develop(tone.read(path), shot, int(path.stem) if frame is None else frame)


def sheet(paths, shot, out, columns=2, width=960):
    """Several frames of a shot side by side, for review."""
    tiles = []
    for p in paths:
        img = still(p, shot)
        tiles.append(cv2.resize(img, (width, round(img.shape[0] * width / img.shape[1])), interpolation=cv2.INTER_AREA))
    while len(tiles) % columns:
        tiles.append(np.zeros_like(tiles[0]))
    tone.write(out, np.vstack([np.hstack(tiles[i : i + columns]) for i in range(0, len(tiles), columns)]))


assert set(LOOKS) <= set(plan.SHOTS)
