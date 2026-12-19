"""Keep the brush tip, the ink it leaves and the tracking camera in one space."""

from functools import lru_cache

import cv2
import numpy as np
from scipy.interpolate import CubicSpline

from landscape import W, H, CACHE, over


class Stroke:
    """Parametrize a pen stroke by distance, with a small lift at either end."""

    def __init__(self, a, b, points):
        self.a, self.b = a, b
        knots = np.asarray(points, float)
        d = np.r_[0, np.cumsum(np.linalg.norm(np.diff(knots[:, :2], axis=0), axis=1))]
        self.length = d[-1]
        self.curve = CubicSpline(d / d[-1], knots, bc_type="natural")

    def sample(self, progress):
        s = np.clip(progress, 0.0, 1.0)
        # Speed along the line is almost constant in the middle. A brief
        # ease at either end deposits a little more pigment there.
        return self.curve(s - 0.64 * np.sin(2 * np.pi * s) / (2 * np.pi))

    def pen(self, t):
        return self.sample((t - self.a) / (self.b - self.a))


def position(strokes, t):
    for i, stroke in enumerate(strokes):
        if t < stroke.a:
            if not i:
                x, y, _ = stroke.sample(0)
                return x - 80 * (stroke.a - t), y - 114 * (stroke.a - t), 0.0
            last = strokes[i - 1]
            k = (t - last.b) / (stroke.a - last.b)
            weight = k * k * (3.0 - 2.0 * k)
            x, y, _ = last.sample(1) * (1 - weight) + stroke.sample(0) * weight
            return x, y - 13 * np.sin(np.pi * k), 0.0
        if t <= stroke.b:
            return stroke.pen(t)
    x, y, _ = strokes[-1].sample(1)
    return x + 23 * (t - strokes[-1].b), y - 65 * (t - strokes[-1].b), 0.0


@lru_cache
def solo():
    # Pick up the exact broken contour from the blue-green layer.
    # Smooth only its tiny notches so the pointer follows the brush's
    # center without trying to visit every fibre at its edge.
    y = np.load(CACHE / "crest.npy")

    def peak(a, b):
        x = np.linspace(a, b, 43)
        return np.stack(
            (x, y[np.rint(x).astype(int)] + 3, 4.0 + 7 * np.sin(np.linspace(0, np.pi, len(x))) ** 2),
            axis=1,
        )

    u = np.linspace(-np.pi / 2, 1.53 * np.pi, 38)
    disc = np.stack(
        (1220 + 86 * np.cos(u), 310 + 86 * np.sin(u), 5.0 + 8 * np.sin(u + 1.57) ** 2), axis=1
    )
    return [
        Stroke(13.42, 14.96, peak(140, 492)),
        Stroke(
            15.10, 15.71, [(467, 339, 6), (422, 280, 26), (389, 194, 38), (349, 128, 17), (333, 149, 2)]
        ),
        Stroke(15.86, 16.68, [(318, 193, 7), (302, 297, 33), (268, 411, 64), (197, 523, 12)]),
        Stroke(16.91, 18.27, disc),
        Stroke(
            18.41,
            19.08,
            [
                (1204, 250, 9),
                (1167, 310, 29),
                (1201, 364, 41),
                (1261, 345, 29),
                (1267, 290, 13),
                (1216, 285, 4),
            ],
        ),
        Stroke(19.30, 20.04, [(1183, 533, 1), (1184, 631, 3), (1187, 746, 3), (1186, 831, 2)]),
        Stroke(20.16, 20.71, [(1164, 563, 2), (1202, 587, 9), (1238, 618, 14), (1256, 679, 3)]),
        Stroke(20.82, 21.36, [(1161, 582, 4), (1161, 653, 22), (1152, 721, 26), (1137, 787, 1)]),
        Stroke(21.44, 21.95, [(1142, 785, 3), (1208, 771, 18), (1269, 758, 16), (1271, 700, 2)]),
        Stroke(22.12, 22.7, [(1012, 815, 1), (1100, 843, 9), (1264, 846, 10), (1367, 806, 1)]),
        Stroke(22.91, 23.38, [(1252, 887, 2), (1154, 891, 3), (1012, 883, 2), (828, 889, 0.4)]),
        Stroke(23.56, 24.50, [(772, 907, 1), (964, 920, 4.1), (1253, 922, 5.1), (1484, 918, 0.3)]),
    ]


def build_art():
    def image(name):
        return cv2.imread(str(CACHE / f"{name}.png"), cv2.IMREAD_UNCHANGED)

    def put(name, img):
        cv2.imwrite(
            str(CACHE / f"{name}.png"),
            np.ascontiguousarray(img[:, :, :3]),
            [cv2.IMWRITE_PNG_COMPRESSION, 1],
        )

    full = image("sky")
    for k in range(4):
        sheet = image(f"ridge{k}")
        if k == 2:
            a = sheet[:, :, 3]
            scale = a.shape[1] // W
            y = np.argmax(a > 178, axis=0).astype(np.float32)
            y = y.reshape(W, scale).mean(axis=1) / scale
            np.save(CACHE / "crest.npy", cv2.GaussianBlur(y[None, :], (0, 0), 5)[0])
        over(full, sheet)
        del sheet
    put("draft", full)
    for name in ["river", "bank", "junk", "pine", "flock"]:
        over(full, image(name))
    put("finished", full)


def field(paths, scale):
    """Integrate the distance travelled by the spreading ink from every
    dab. The earliest wavefront may have started far from the nearest
    part of the path, especially in the middle of the circular sun.
    """
    h, w = H * scale, W * scale
    clock = np.full((h, w), 50, np.float32)
    pressure = np.full_like(clock, 4)
    wash = np.full((H // 2, W // 2), 50, np.float32)
    sail = wash.copy()
    sun = wash.copy()
    y, x = np.mgrid[:H:2, :W:2].astype(np.float32)
    for path in paths:
        rate = 168.0 if path.a < 16.8 else (91.0 if path.a < 23 else 242.0)
        delay = 0.18 if path.a < 19.2 else 0.26
        if 19.2 < path.a < 20.1:
            delay = 0.7
        field = sail if path.a >= 19.2 else (sun if path.a >= 16.8 else wash)
        for t in np.linspace(path.a, path.b, 1 + round(path.length / 4)):
            px, py, _ = path.pen(t)
            front = np.sqrt((x - np.float32(px)) ** 2 + (y - np.float32(py)) ** 2)
            front /= rate
            front += t + delay
            np.minimum(field, front, out=field)

        # The fine field stores the time and normalized radius of the
        # wet brush. Stamp the rounded nib along the whole spline so a
        # tight corner never leaves a hole at the beginning of a line.
        u = np.linspace(0, 1, round(2 * scale * path.length), dtype=np.float32)
        data = path.sample(u).astype(np.float32) * scale
        # A later sail crosses the mast. Its wider radius should not punch
        # a gap in the mast before it arrives. Blend only after finding
        # the best nib distance for this entire pass.
        lo, top = np.maximum(0, np.min(data[:, :2] - 2 * data[:, 2:], axis=0).astype(int) - 4)
        hi, bottom = np.minimum([w, h], np.max(data[:, :2] + 2 * data[:, 2:], axis=0).astype(int) + 4)
        local = np.full((bottom - top, hi - lo), 4, np.float32)
        stamp = np.full_like(local, 50)
        for (px, py, radius), when in zip(data, path.a + (path.b - path.a) * u):
            radius = max(radius, 0.7 * scale)
            pad = radius * 2 + 1
            l, r = max(0, int(px - pad)), min(w, int(px + pad + 1))
            a, b = max(0, int(py - pad)), min(h, int(py + pad + 1))
            dy, dx = np.ogrid[a:b, l:r]
            rel = np.sqrt((dx - px) ** 2 + (dy - py) ** 2) / radius
            p = local[a - top : b - top, l - lo : r - lo]
            v = stamp[a - top : b - top, l - lo : r - lo]
            new = rel < p
            p[new] = rel[new]
            v[new] = when
        p = pressure[top:bottom, lo:hi]
        v = clock[top:bottom, lo:hi]
        new = (local < p) & (p > 1.01)
        p[new] = local[new]
        v[new] = stamp[new]
    wash = np.minimum(sun, np.maximum(wash, 13.21 + np.maximum(0, x - 391) / 157.0))
    return (clock, pressure, cv2.resize(wash, (w, h)), cv2.resize(sail, (w, h)))


def build_fields():
    h, w = H * 2, W * 2
    clock, pressure, soak, sail = field(solo(), 2)
    y, x = np.ogrid[:h, :w]
    x, y = x * 0.5, y * 0.5
    # The rising sun starts from bare paper. A wet front from the
    # mountain cannot arrive there until its outline is nearly closed.
    sky = np.minimum(soak, 17.12 + np.abs(x - 390) / 372 + np.abs(y - 181) / 451)
    # Hold the main river in reserve for the last two water strokes.
    sky = np.minimum(sky, 18.62 + np.abs(x - 1220) / 428 + np.abs(y - 338) / 529)
    late = 21.31 + np.maximum(0, y - 624) / 314 + np.abs(x - 1168) / 330
    sail = np.minimum(sail, late)
    # Half floats preserve the brush clock to better than a frame while
    # keeping all four fields in a single filtered texture fetch.
    times = np.stack((clock, np.clip(pressure, 0, 4), sky, sail), axis=2)
    np.save(CACHE / "ink.npy", times.astype(np.float16))


if __name__ == "__main__":
    build_art()
    build_fields()
