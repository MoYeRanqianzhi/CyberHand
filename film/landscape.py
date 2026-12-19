"""Paint the long scroll in separable layers, in a 1920 x 1080 design space.

Mineral washes, rock creases and the dry edges of the brush use noise at
different scales. Keeping that noise in paper coordinates lets the camera
move into the painting without making its pigment boil from frame to frame.
"""

from __future__ import annotations

from pathlib import Path
import argparse
import math

import cv2
import numpy as np
import skia
from scipy.interpolate import PchipInterpolator

ROOT = Path(__file__).resolve().parents[1]
CACHE = ROOT / ".cache" / "art"
CACHE.mkdir(exist_ok=True, parents=True)
W, H = 1920, 1080
cv2.setNumThreads(4)


def rgb(s):
    return np.frombuffer(bytes.fromhex(s), np.uint8).astype(np.float32)


def mix(a, b, t):
    return a + (b - a) * np.clip(t, 0.0, 1.0)[..., None]


def ease(x):
    x = np.clip(x, 0.0, 1.0)
    return x * x * (3.0 - 2.0 * x)


def save(name, data):
    cv2.imwrite(
        str(CACHE / f"{name}.png"), cv2.cvtColor(data, cv2.COLOR_RGBA2BGRA), [cv2.IMWRITE_PNG_COMPRESSION, 2]
    )


def over(layer, ink):
    h, w = layer.shape[:2]
    for y in range(0, h, 220):
        slab = ink[y : y + 220].astype(np.float32)
        dst = layer[y : y + 220]
        a, b = slab[:, :, 3:], dst[:, :, 3:] * (1 - slab[:, :, 3:] / 255)
        dst[:, :, :3] = (a * slab[:, :, :3] + b * dst[:, :, :3]) / np.maximum(1, a + b)
        dst[:, :, 3:] = np.minimum(255, a + b)
    return layer


class Brush:
    """Small samples of a tapering brush are joined at the outer edges.

    A stroke has its own width profile. Splitting it into lobes leaves
    channels of dry paper, especially on the rock and pine silhouettes.
    """

    def __init__(self, scale, width=W, height=H):
        self.s = scale
        self.surface = skia.Surface(int(width * scale), int(height * scale))
        self.c = self.surface.getCanvas()
        self.c.clear(0)
        self.c.scale(scale, scale)
        self.p = skia.Paint(AntiAlias=True)

    def color(self, shade, alpha):
        self.p.setColor(int(255 * np.clip(alpha, 0, 1)) << 24 | int(shade, 16))

    def fill(self, points, shade, alpha=1):
        self.color(shade, alpha)
        p = skia.Path()
        p.addPoly([tuple(v) for v in points], True)
        self.c.drawPath(p, self.p)

    def oval(self, x, y, rx, ry, shade, alpha=1):
        self.color(shade, alpha)
        self.c.drawOval(skia.Rect.MakeLTRB(x - rx, y - ry, x + rx, y + ry), self.p)

    def stroke(self, points, widths, shade, alpha=1):
        points = np.array(points, np.float32)
        widths = np.broadcast_to(np.array(widths, np.float32), (len(points),))
        d = np.vstack((points[1:], points[-1])) - np.vstack((points[0], points[:-1]))
        n = d[:, ::-1] * [-1.0, 1.0] * (widths * 0.5 / np.maximum(0.0001, np.linalg.norm(d, axis=1)))[:, None]
        self.fill(np.vstack((points + n, (points - n)[::-1])), shade, alpha)

    def pixels(self):
        return self.surface.makeImageSnapshot().toarray(
            colorType=skia.ColorType.kRGBA_8888_ColorType, alphaType=skia.AlphaType.kUnpremul_AlphaType
        )


class Scroll:
    def __init__(self, scale):
        self.s = scale
        self.width, self.height = W * scale, H * scale
        self.rng = np.random.default_rng(1683)

    def noise(self, dx, dy, height=None, width=None):
        h = height or self.height
        w = width or self.width
        return cv2.resize(
            self.rng.standard_normal(
                (max(2, round(h / self.s / dy)), max(2, round(w / self.s / dx))), np.float32
            ),
            (w, h),
            interpolation=cv2.INTER_CUBIC,
        )

    def sky(self):
        rng = self.rng
        # Water and sky meet inside the vapor. The horizontal fibres in
        # the lake are reflected wavelets, separate from the paper tooth.
        out = np.full((self.height, self.width, 4), 255, np.uint8)
        cloud = (
            self.noise(330, 160) * 0.39
            + self.noise(140, 36) * 0.23
            + self.noise(64, 12) * 0.095
            + self.noise(18, 5) * 0.04
        )
        x = np.arange(self.width, dtype=np.float32)[None, :] / self.s
        for i in range(0, self.height, 180):
            dst = out[i : i + 180]
            y = np.arange(i, i + len(dst), dtype=np.float32)[:, None] / self.s
            v = cloud[i : i + 180]
            warmth = np.exp(-((x - 1220) ** 2 + (y - 302) ** 2) / 235000)
            heavens = mix(rgb("e0e5d9"), rgb("fff5db"), 0.2 + y / 650 + v * 0.29)
            heavens = mix(heavens, rgb("ffdb9e"), warmth * (0.67 + 0.19 * v))
            water = mix(rgb("f9ebcf"), rgb("288889"), (y - 640) / 490 + v * 0.23)
            water = mix(water, rgb("fff0c9"), np.exp(-(((x - 1220) / 280) ** 2)) * 0.59)
            col = mix(heavens, water, ease((y - 602) / 58))
            col += (v * 4 + rng.normal(0, 2.1, v.shape))[..., None]
            dst[:, :, :3] = np.clip(col, 0, 255)
        # A vermilion disk carries a faint mottled mineral wash. A
        # translucent band of haze passes over its lower quarter.
        b = Brush(self.s)
        sx, sy, r = 1220, 310, 90
        b.oval(sx, sy, r, r, "de5931", 1.0)
        for _ in range(3000):
            u, angle = r * rng.random() ** 0.5, rng.random() * math.tau
            xx, yy = sx + u * math.cos(angle), sy + u * math.sin(angle)
            b.oval(xx, yy, rng.uniform(0.2, 1.5), rng.uniform(0.2, 1.3), "ffc67a", rng.uniform(0.12, 0.4))
        for _ in range(86):
            cx = sx + rng.normal(10, 140)
            cy = sy + rng.choice([43, 55, 68, 81]) + rng.normal(0, 4)
            w = rng.exponential(125) + 22
            b.stroke(
                [(cx - w, cy), (cx, cy - 1), (cx + w, cy + 1)],
                [0.05, rng.uniform(0.3, 4), 0.05],
                "fff1d4",
                rng.uniform(0.05, 0.45),
            )
        out = over(out, b.pixels())
        save("sky", out)

    def range(self, idx, knots, base, palette, density, fades, fracture):
        """Build the rock field band by band to keep full-size renders bounded."""
        self.rng = rng = np.random.default_rng(456 + idx)
        s = self.s
        x = np.arange(self.width, dtype=np.float32) / s
        # Eroded contours use the same large ridges as the internal
        # strata. Near the water the mountains dissolve into blank paper.
        prof = PchipInterpolator(*np.array(knots).T)(x).astype(np.float32)
        hill = ease((base - prof) / 155)
        broken = sum(
            self.noise(k, 1, 1)[0] * a
            for k, a in ((53, 8), (23, 7), (11, 4.7), (4, 2.5), (1.8, 1.15), (0.7, 0.55))
        )
        prof += broken * hill * fracture
        crest = np.maximum(0, base - prof)
        top, end = max(0, int((prof.min() - 40) * s)), min(self.height, round((base + 88) * s))
        height = end - top
        out = np.zeros((self.height, self.width, 4), np.uint8)
        # Different inclinations on the flanks of each peak keep the
        # stone from becoming a regular field of vertical scratches.
        slope = np.gradient(cv2.GaussianBlur(prof[None, :], (0, 0), s * 12)[0]) * s
        field = self.noise(120, 110, height)
        warp = (
            self.noise(64, 115, height) * 19
            + self.noise(27, 50, height) * 6.5
            + self.noise(13, 14, height) * 3.5
            + self.noise(4, 5, height) * 1.25
        )
        grain = self.noise(1.8, 3.6, height)
        sediment = self.noise(175, 15, height) * 0.73 + self.noise(50, 5, height) * 0.27
        forms = self.noise(42, 125, height) + self.noise(17, 93, height) * 0.49
        stria = (
            self.noise(7, 65, height)
            + 0.7 * self.noise(2.8, 25, height)
            + 0.5 * self.noise(1.3, 18, height)
            + 0.24 * self.noise(0.55, 6, height)
        )
        colors = [rgb(p) for p in palette]
        for row in range(0, height, 160):
            j = slice(row, row + 160)
            big, fine, cloud = field[j], grain[j], sediment[j]
            length = len(big)
            y = np.arange(row, row + length, dtype=np.float32)[:, None] / s + top / s
            d = y - prof
            low = base - y
            t = d / (np.maximum(20, crest)[None, :])
            # Deposit ultramarine at the summit, malachite on slopes and
            # pale ochre at the foot. Pigment settles in fine capillaries.
            xx = (
                x + fracture * (warp[j] + 0.11 * d * np.tanh(slope * 0.45) + 0.023 * d * np.sin(0.016 * x))
            ) * s
            yy = np.broadcast_to(np.arange(row, row + length, dtype=np.float32)[:, None], xx.shape)

            def sample(a):
                return cv2.remap(a, xx, yy, cv2.INTER_LINEAR, borderMode=cv2.BORDER_REFLECT)

            broad, thin = sample(forms), sample(stria)
            cut = np.abs(broad * 0.78 + thin * 0.135)
            shadow = np.tanh(0.58 * slope) * -0.14 + 0.23 * big + 0.28 * broad + 0.16 * thin + 0.047 * fine
            ridges = np.exp(-cut * 7.5)
            grade = t + 0.053 * thin + 0.091 * big
            color = mix(colors[0], colors[1], ease(grade * 1.58 + 0.14))
            color = mix(color, colors[2], ease((grade - 0.51) * 1.96))
            color = mix(color, colors[3], (shadow * 0.85 + 0.24) * density)
            color = mix(
                color,
                colors[4],
                (ridges * 0.56 + np.maximum(0, thin - 1.1) * 0.17 + np.clip(-slope * 0.05, 0, 0.12))
                * density,
            )
            color += ((thin * 2.3 + fine * 3.8 + rng.normal(0, 2.7, fine.shape)) * density)[..., None]
            # Pooled ink holds a dark seam just below the contour. A
            # narrow broken ridge of warm light sits inside this seam.
            dist = d + fine * 0.54
            seam = np.exp(-np.maximum(0, dist) / (1.6 + 0.9 * fracture)) * 0.85
            color = mix(color, colors[3], seam)
            glint = np.exp(-(((dist - 1.5 - 0.45 * thin) / 0.8) ** 2))
            color = mix(color, rgb("f7ce78"), glint * ease(0.51 + 0.38 * thin - 0.15 * slope) * density)
            fade, opacity, foot = fades
            mist = ease((low + cloud * 14 + big * 11 + foot) / fade)
            a = ease(dist * s + 0.5) * opacity * mist * ease((crest[None, :] + 9) / 74)
            part = out[top + row : top + row + length]
            part[:, :, :3] = np.clip(color, 0, 255)
            part[:, :, 3] = a * 255
            part[a < 0.002] = 0

        # Small broken mineral dots and dry pine silhouettes are clustered
        # along the light edge. Many uninterrupted spans stay bare.
        b = Brush(s)
        if idx >= 1:
            for _ in range(int(220 * density)):
                pos = rng.uniform(0, W)
                if crest[min(len(x) - 1, int(pos * s))] < 90:
                    continue
                size = rng.uniform(0.3, 1.6) * (1.0 + idx * 0.24)
                for _ in range(rng.integers(10, 28)):
                    cx = pos + rng.normal() * 8
                    cy = prof[int(np.clip(cx * s, 0, len(prof) - 1))] + rng.exponential(5)
                    b.oval(
                        cx,
                        cy,
                        rng.uniform(0.3, 2.1) * size,
                        rng.uniform(0.25, 1.3) * size,
                        rng.choice([palette[3], palette[3], palette[4], "f3be69"]),
                        rng.uniform(0.22, 0.89),
                    )
            for i in range(20 + idx * 6):
                xx = rng.uniform(0, W)
                for _ in range(rng.integers(2, 10)):
                    cx = xx + rng.normal() * 13
                    k = int(np.clip(cx * s, 0, len(prof) - 1))
                    if crest[k] < 103 or abs(slope[k]) > 0.93:
                        continue
                    cy = prof[k] + rng.uniform(0, 6)
                    h = rng.uniform(4, 11) * (idx + 0.5) * 0.69
                    tree(b, rng, cx, cy, h, palette[3], 0.85 if idx > 1 else 0.5)
        save(f"ridge{idx}", over(out, b.pixels()))

    def mountains(self):
        # The distant range has a deliberate opening around the sun. The
        # two nearer ranges bend down from opposite sides of that opening.
        self.range(
            0,
            [
                (-60, 266),
                (31, 342),
                (268, 228),
                (405, 331),
                (503, 310),
                (580, 278),
                (700, 340),
                (794, 272),
                (896, 358),
                (976, 339),
                (1094, 434),
                (1180, 473),
                (1303, 430),
                (1416, 367),
                (1481, 376),
                (1620, 249),
                (1740, 323),
                (1846, 260),
                (1950, 218),
            ],
            637,
            ("759c9f", "b8c3b0", "dfd8b7", "789ca0", "e5cd9c"),
            0.47,
            (164, 0.62, 12),
            1.05,
        )
        self.range(
            1,
            [
                (-60, 312),
                (54, 243),
                (204, 355),
                (320, 334),
                (452, 343),
                (605, 383),
                (708, 315),
                (797, 400),
                (896, 381),
                (1005, 507),
                (1061, 485),
                (1147, 524),
                (1240, 490),
                (1299, 514),
                (1403, 419),
                (1456, 453),
                (1530, 337),
                (1655, 394),
                (1740, 312),
                (1817, 342),
                (1950, 244),
            ],
            643,
            ("407c88", "77a49c", "c6b992", "335d6e", "efcea2"),
            0.6,
            (163, 0.77, 12),
            1.0,
        )
        self.range(
            2,
            [
                (-70, 255),
                (16, 185),
                (85, 215),
                (141, 277),
                (224, 289),
                (263, 188),
                (305, 158),
                (354, 81),
                (398, 116),
                (454, 296),
                (507, 325),
                (556, 246),
                (582, 257),
                (632, 401),
                (701, 437),
                (817, 389),
                (926, 504),
                (995, 518),
                (1085, 563),
                (1170, 591),
                (1277, 562),
                (1387, 521),
                (1485, 511),
                (1550, 412),
                (1617, 437),
                (1700, 329),
                (1774, 216),
                (1847, 251),
                (1980, 134),
            ],
            655,
            ("154f68", "258884", "95a780", "113e50", "d5bc77"),
            0.93,
            (174, 0.97, 9),
            1.23,
        )
        self.range(
            3,
            [
                (-30, 345),
                (64, 288),
                (103, 335),
                (145, 343),
                (215, 517),
                (292, 493),
                (360, 355),
                (392, 368),
                (456, 476),
                (528, 415),
                (599, 532),
                (680, 572),
                (742, 532),
                (840, 582),
                (933, 604),
                (1065, 686),
                (1242, 691),
                (1343, 602),
                (1390, 586),
                (1495, 499),
                (1530, 488),
                (1609, 568),
                (1685, 532),
                (1750, 368),
                (1853, 385),
                (1926, 304),
            ],
            692,
            ("103349", "156363", "789664", "092633", "cca75c"),
            0.96,
            (123, 0.99, 2),
            0.93,
        )


def tree(b, rng, x, y, h, color, alpha):
    """Tiny distant cedars have an open side and a crooked bare trunk."""
    lean = rng.uniform(-0.16, 0.16) * h
    b.stroke(
        [(x, y), (x + lean * 0.4, y - 0.52 * h), (x + lean, y - h)], [h * 0.07, h * 0.048, 0.03], color, alpha
    )
    for i in range(9):
        t = 0.19 + 0.087 * i
        u, v = x + t * lean, y - t * h
        a = h * rng.uniform(0.11, 0.31) * (1.15 - t)
        b.stroke(
            [
                (u - a, v + 0.12 * h),
                (u - a * 0.45, v + h * 0.041),
                (u, v),
                (u + 0.54 * a, v + 0.03 * h),
                (u + a, v + 0.09 * h),
            ],
            [0.1, 0.062 * h, 0.092 * h, 0.08 * h, 0.1],
            color,
            alpha,
        )


def composite(size=1600, names=None):
    names = names or ["sky", "ridge0", "ridge1", "ridge2", "ridge3", "river", "bank", "junk", "pine", "flock"]
    img = np.zeros((size * 9 // 16, size, 4), np.uint8)
    for name in names:
        p = CACHE / (name + ".png")
        if p.exists():
            alpha = cv2.imread(str(p), -1)
            over(img, cv2.resize(alpha, (size, size * 9 // 16), interpolation=cv2.INTER_AREA))
    cv2.imwrite(str(CACHE / "look.png"), img[:, :, :3])


if __name__ == "__main__":
    arg = argparse.ArgumentParser()
    arg.add_argument("-s", type=int, default=2)
    arg.add_argument("layers", nargs="*", default=["sky", "mountains"])
    options = arg.parse_args()
    scroll = Scroll(options.s)
    for name in options.layers:
        print(name, flush=True)
        getattr(scroll, name)()
    composite()
