"""Rebuild the agent's own painting, large enough for a cinema and in layers.

assets/lakeside-sunset.png is the canvas an agent painted through
`cyberhand use`. It has a dozen flat colors and 800 pixels across. Every
pixel votes for its nearest color, the votes are enlarged instead of the
pixels, and the winner is taken at the new size, so edges come out smooth and
nothing is invented. The layers then go down in the order a painter would
work, from the sky to the birds.
"""

from concurrent.futures import ProcessPoolExecutor
from pathlib import Path
import sys

import cv2
import numpy as np
from scipy import ndimage

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "film"))
import ease  # noqa: E402
import plan  # noqa: E402

LENGTH = plan.SHOTS["paint"][1]
GROW = 5  # enlargement of the original canvas
DONE = 150  # last brush stroke, in frames
COLORS = {
    "sky": "ffc18e", "water": "6ebdc2", "navy": "122e46", "red": "f75b42", "plum": "515987",
    "teal": "275471", "cream": "fff2d2", "rose": "da7c7a", "mauve": "a57791", "deep": "3a8da0", "paper": "ffffff",
}
HORIZON = 266
SUN = (558, 131, 75)  # center and radius on the original canvas


def linear(code):
    return np.array([int(code[i : i + 2], 16) for i in (0, 2, 4)], np.float32)


def enlarge():
    """Color votes at the new size, as an index map plus the palette."""
    img = cv2.imread(str(ROOT / "assets" / "lakeside-sunset.png"))[..., ::-1].astype(np.float32)
    table = np.stack([linear(c) for c in COLORS.values()])
    apart = np.sqrt(((img[:, :, None] - table) ** 2).sum(-1))
    votes = np.exp(-(apart**2) / (2 * 30.0**2))
    # Halfway between cream and plum lies something close to mauve. The
    # in-between colors may only claim a pixel if they really occur beside
    # it. Fine lines are drawn in the others, which stay free to vote.
    for k, name in enumerate(COLORS):
        if name in ("water", "plum", "teal", "rose", "mauve", "deep"):
            near = cv2.boxFilter((apart[..., k] < 24).astype(np.float32), -1, (5, 5), normalize=False)
            votes[..., k] *= near >= 3
        elif name in ("navy", "cream"):
            votes[..., k] = np.maximum(votes[..., k], 0.8 * np.exp(-(apart[..., k] ** 2) / (2 * 62.0**2)))
    votes /= votes.sum(-1, keepdims=True) + 1e-6
    h, w = img.shape[:2]
    best = np.full((h * GROW, w * GROW), -1.0, np.float32)
    index = np.zeros(best.shape, np.uint8)
    for k in range(len(table)):
        big = cv2.resize(votes[..., k].astype(np.float32), (w * GROW, h * GROW), interpolation=cv2.INTER_CUBIC)
        big = cv2.GaussianBlur(big, (0, 0), 0.52 * GROW)
        index[big > best] = k
        best = np.maximum(best, big)
    return index, table


def below(mask, floor):
    """Fill every column of a hill from its ridge down to the waterline."""
    out = np.zeros_like(mask)
    ridge = np.where(mask.any(0), mask.argmax(0), mask.shape[0])
    rows = np.arange(mask.shape[0])[:, None]
    # Trees and the mast interrupt a ridge. Bridge those gaps in a line.
    x = np.arange(mask.shape[1])
    ok = ridge < floor
    if ok.any():
        near = ndimage.binary_dilation(ok, iterations=26 * GROW)
        ridge = np.where(near, np.interp(x, x[ok], ridge[ok]), mask.shape[0])
        out = (rows >= ridge) & (rows < floor)
    return out


def layers(index):
    """(name, mask, color or None for the finished canvas, start, end, bands)"""
    name = {k: i for i, k in enumerate(COLORS)}
    is_ = lambda *k: np.isin(index, [name[c] for c in k])
    h, w = index.shape
    y, x = np.mgrid[0:h, 0:w]
    line = HORIZON * GROW
    frame = ndimage.binary_fill_holes(~is_("paper"))
    box = lambda x0, y0, x1, y1: (x >= x0 * GROW) & (x < x1 * GROW) & (y >= y0 * GROW) & (y < y1 * GROW)
    above = y < line
    boat = box(305, 168, 502, 377) & (is_("navy", "cream", "red") | (is_("sky") & box(340, 235, 410, 345)))
    boat &= ndimage.binary_dilation(ndimage.binary_opening(boat, iterations=2), iterations=6)
    birds = is_("navy") & box(440, 40, 610, 125)
    # The left cloud touches the summit. Follow the slope to part them.
    slope = np.where(x < 262 * GROW, 0.92 * (262 * GROW - x), 0.80 * np.maximum(x - 296 * GROW, 0)) + 87 * GROW
    snow = is_("cream") & box(150, 85, 372, 178) & (y > slope)
    clouds = is_("cream") & above & ~snow & ~boat
    land = is_("navy") & ~boat & ~birds & (above | box(0, 266, 275, 292) | box(600, 262, 800, 290) | (y > 355 * GROW))
    bush = is_("teal") & (y > 380 * GROW)
    solid = lambda m: ndimage.binary_opening(m, iterations=2 * GROW)
    ridge = below(solid(is_("plum", "mauve") & above & ~boat) | snow, line)
    return [
        ("sky", frame & above, "sky", 0, 30, 4),
        ("rose", below(solid(is_("rose") & above), line) & frame, "rose", 24, 40, 1),
        ("plum", ridge & frame, "plum", 36, 54, 2),
        ("mauve", is_("mauve") & above, "mauve", 52, 62, 1),
        ("snow", snow, "cream", 58, 66, 1),
        ("teal", below(solid(is_("teal") & above), line) & frame, "teal", 62, 76, 1),
        ("water", frame & ~above, "water", 72, 96, 3),
        ("deep", is_("deep"), "deep", 92, 102, 1),
        ("clouds", clouds, "cream", 98, 108, 1),
        ("land", land | bush, None, 104, 122, 1),
        ("boat", boat, None, 118, 134, 1),
        ("glint", ~above & frame & is_("cream", "sky", "red", "rose") & ~boat, None, 130, 142, 0),
        ("birds", birds, None, 140, DONE, 0),
        ("rest", np.ones_like(frame), None, DONE - 2, DONE, 1),
    ]


def order(mask, bands, seed):
    """When each pixel of a layer is reached, from 0 to 1.

    Large areas are filled in rows, back and forth. Small marks land one by
    one. A little bristle noise keeps the wet edge from looking like a wipe.
    """
    h, w = mask.shape
    rows, cols = np.nonzero(mask.any(1))[0], np.nonzero(mask.any(0))[0]
    y0, y1, x0, x1 = rows[0], rows[-1] + 1, cols[0], cols[-1] + 1
    rng = np.random.default_rng(seed)
    if bands == 0:
        label, count = ndimage.label(mask)
        turn = np.concatenate([[0], rng.permutation(count) / max(count, 1)])
        u = turn[label] * 0.86 + 0.14 * (np.arange(w)[None] - x0) / (x1 - x0)
        return u.astype(np.float32)
    grain = cv2.resize(rng.normal(size=(h // 14 + 2, 24)).astype(np.float32), (w, h), interpolation=cv2.INTER_LINEAR)
    grain += 0.6 * cv2.resize(rng.normal(size=(h // 5 + 2, 14)).astype(np.float32), (w, h), interpolation=cv2.INTER_LINEAR)
    y, x = np.mgrid[0:h, 0:w].astype(np.float32)
    along = np.clip((x - x0) / (x1 - x0) + 0.022 * grain, 0, 1)
    row = np.clip((y - y0) / (y1 - y0) * bands + 0.10 * np.sin(x / w * 9 + seed), 0, bands - 1e-3)
    k = np.floor(row)
    along = np.where(k % 2 == 0, along, 1 - along)
    return ((k + along) / bands).astype(np.float32)


_plan = None


def _setup():
    global _plan
    if _plan is None:
        index, table = enlarge()
        final = table[index]
        name = {k: i for i, k in enumerate(COLORS)}
        _plan = [(n, m, final if c is None else table[name[c]], a, b, order(m, k, i)) for i, (n, m, c, a, b, k) in enumerate(layers(index))]
    return _plan


def _frames(frames):
    steps = _setup()
    out = ROOT / ".cache" / "art" / "paint"
    h, w = steps[0][1].shape
    y, x = np.mgrid[0:h, 0:w]
    sun = np.hypot(x / GROW - SUN[0], y / GROW - SUN[1]) < SUN[2]
    for f in frames:
        canvas = np.full((h, w, 3), 255, np.float32)
        for name, mask, color, a, b, u in steps:
            if f < a:
                break
            on = mask & (u <= ease.smooth(ease.ramp(f, a, b)) * 1.001) if f < b else mask
            canvas[on] = color[on] if np.ndim(color) == 3 else color
            if name == "sky":
                canvas[sun] = linear(COLORS["red"])
        cv2.imwrite(str(out / f"{f:04d}.png"), canvas[..., ::-1].astype(np.uint8), [cv2.IMWRITE_PNG_COMPRESSION, 2])


def brush():
    """Where the wet edge is on each frame, in original canvas pixels."""
    where = {}
    for name, mask, color, a, b, u in _setup()[:-1]:
        small = mask[::8, ::8]
        y, x = np.nonzero(small)
        v = u[::8, ::8][small]
        for f in range(a, b):
            p = float(ease.smooth(ease.ramp(f, a, b)))
            near = np.abs(v - p) < 0.05
            if near.any():
                spot = np.array([x[near].mean(), y[near].mean()]) * 8 / GROW
                where.setdefault(f, []).append((spot, (f - a) / (b - a)))
    path = []
    for f in range(-1, LENGTH + 1):
        spots = where.get(f)
        path.append(spots[-1][0] if spots and (len(spots) == 1 or spots[-1][1] > 0.25) else spots[0][0] if spots else [np.nan] * 2)
    path = np.array(path)
    t = np.arange(len(path))
    for k in range(2):
        ok = np.isfinite(path[:, k])
        path[:, k] = np.interp(t, t[ok], path[ok, k])
    return np.column_stack([ndimage.gaussian_filter1d(path[:, k], 2.0) for k in range(2)])


def prepare(lang=None, workers=8):
    out = ROOT / ".cache" / "art" / "paint"
    cue = ROOT / ".cache" / "cue" / "paint.npz"
    out.mkdir(parents=True, exist_ok=True)
    cue.parent.mkdir(parents=True, exist_ok=True)
    if len(list(out.glob("*.png"))) > DONE and cue.exists() and cue.stat().st_mtime > Path(__file__).stat().st_mtime:
        return
    np.savez(cue, brush=brush())
    frames = np.arange(DONE + 1)
    with ProcessPoolExecutor(workers) as pool:
        list(pool.map(_frames, [frames[i::workers] for i in range(workers)]))


if __name__ == "__main__":
    prepare()
    print("paint ready")
