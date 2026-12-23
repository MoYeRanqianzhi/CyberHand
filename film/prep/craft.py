"""One machine instruction, written by hand.

`vpcmpeqd` with a memory operand is the comparison at the heart of the
JPEG encoder's fast path, see docs/jpeg-avx2.md in the main repository. The
letters come from the Hershey script, a font made of single pen strokes.
Digits and brackets are redrawn, because that font doubles their lines.
"""

from pathlib import Path
import sys

import cv2
from HersheyFonts import HersheyFonts
import numpy as np
from scipy.interpolate import splev, splprep

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "film"))
from strokes import arc, even  # noqa: E402

TEXT = "vpcmpeqd ymm0, ymm1, [rsi]"
UNIT = 0.125  # stage units per font unit
BEGIN, END = 6, 150


def bend(stroke):
    """Turn a font polyline into a pen line: smooth, except at real corners."""
    q = np.array(stroke, float)
    q = q[np.r_[True, np.hypot(*np.diff(q, axis=0).T) > 1e-6]]
    if len(q) < 3:
        return q
    way = np.degrees(np.arctan2(*np.diff(q, axis=0).T[::-1]))
    turn = np.abs((np.diff(way) + 180) % 360 - 180)
    cuts = [0, *(np.flatnonzero(turn > 80) + 1), len(q) - 1]
    out = []
    for a, b in zip(cuts, cuts[1:]):
        part = q[a : b + 1]
        if len(part) > 2:
            spline, _ = splprep(part.T, s=0.12 * len(part), k=min(3, len(part) - 1))
            part = np.column_stack(splev(np.linspace(0, 1, 12 * len(part)), spline))
        out.append(part)
    return np.vstack(out)


def slanted(points):
    p = np.asarray(points, float)
    return np.column_stack([p[:, 0] + 0.26 * p[:, 1], p[:, 1]])


# In font units with y up from the baseline: advance width, then strokes.
OWN = {
    "0": (17, [slanted(np.column_stack([7.5 + 5.6 * np.cos(a := np.radians(np.linspace(75, 435, 60))), 10.2 + 10.2 * np.sin(a)]))]),
    "1": (13, [slanted(np.vstack([np.linspace((3.2, 15.4), (7.6, 20.4), 12), np.linspace((7.6, 20.4), (7.6, 0), 30)]))]),
    ",": (8, [np.array([(3.4, 1.2), (3.2, -0.6), (1.2, -3.8)])]),
    "[": (12, [np.array([(9.0, 23.0), (4.0, 23.0), (4.0, -6.5), (9.0, -6.5)])]),
    "]": (12, [np.array([(2.0, 23.0), (7.0, 23.0), (7.0, -6.5), (2.0, -6.5)])]),
    " ": (13, []),
}


def write_line():
    """Strokes in writing order, y up, the line centered on x = 0."""
    font = HersheyFonts()
    font.load_default_font("scripts")
    out, x = [], 0.0
    for c in TEXT:
        if c in OWN:
            wide, strokes = OWN[c]
            out += [s + [x, 0] for s in strokes]
            x += wide
            continue
        # The font hangs its letters around the middle, not the baseline.
        strokes = [bend(s) * [1, -1] + [0, 9.4] for s in font.strokes_for_text(c)]
        points = np.vstack(strokes)
        out += [s + [x - points[:, 0].min(), 0] for s in strokes]
        x += np.ptp(points[:, 0]) - 0.6
    return out


def prepare(lang):
    # The block has a square window for the painting: the sun and the boat.
    art = ROOT / ".cache" / "art" / "craft"
    art.mkdir(parents=True, exist_ok=True)
    whole = cv2.imread(str(ROOT / "assets" / "lakeside-sunset.png"))
    h, w = whole.shape[:2]
    left = round(w * 0.345)
    cv2.imwrite(str(art / "paint.png"), whole[:, left : left + h])

    strokes = write_line()
    points = np.vstack(strokes)
    middle = (points[:, 0].min() + points[:, 0].max()) / 2
    strokes = [even((s - [middle, 0]) * UNIT, 0.035) for s in strokes]
    size = np.array([np.linalg.norm(np.diff(s, axis=0), axis=1).sum() for s in strokes])
    gap = np.array([np.linalg.norm(b[0] - a[-1]) for a, b in zip(strokes, strokes[1:])] + [0])
    cost = np.concatenate([[c, 0.45 * g] for c, g in zip(size**0.85, gap)])
    at = BEGIN + (END - BEGIN) * np.concatenate([[0], np.cumsum(cost)]) / cost.sum()
    out = ROOT / ".cache" / "cue" / f"craft-{lang}.npz"
    np.savez(out, points=np.vstack(strokes), count=[len(s) for s in strokes],
             when=np.concatenate([np.linspace(at[2 * i], at[2 * i + 1], len(s)) for i, s in enumerate(strokes)]))
    return strokes


if __name__ == "__main__":
    import skia

    strokes = prepare("any")
    surface = skia.Surface(1900, 300)
    canvas = surface.getCanvas()
    canvas.clear(0xFF05060A)
    pen = skia.Paint(Color=0xFF9BE4FF, AntiAlias=True, Style=skia.Paint.kStroke_Style, StrokeWidth=5, StrokeCap=skia.Paint.kRound_Cap, StrokeJoin=skia.Paint.kRound_Join)
    for s in strokes:
        path = skia.Path()
        for i, (x, y) in enumerate(s):
            (path.moveTo if i == 0 else path.lineTo)(950 + x * 34, 180 - y * 34)
        canvas.drawPath(path, pen)
    surface.makeImageSnapshot().save(str(ROOT / ".cache/test/craft-line.png"))
    print(len(strokes), "strokes,", round(float(np.ptp(np.vstack(strokes)[:, 0])), 1), "units wide")
