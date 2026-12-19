"""Fine brushwork for the boat, river banks, pines and birds."""

import math

import numpy as np

from landscape import Brush, W, composite, save

GOLD = "efbb67"
INK = "112d35"


def junk(s):
    b = Brush(s)
    rng = np.random.default_rng(601)

    # Receding ribs of a Chinese battened sail. Each panel bows separately
    # between the horizontal spars. The leech pitches forward in the wind.
    def sail(x, y, k):
        c = b.c
        c.save()
        c.translate(x, y)
        c.scale(k, k)
        b.stroke([(2, 41), (0, -45), (-3, -162), (-3, -245)], [5.7, 4, 3, 1.9], INK)
        b.stroke([(-0.4, 36), (-2, -93), (-4, -237)], [0.5, 1, 0.7], GOLD)
        b.stroke(
            [(-3, -243), (-15, -241), (-32, -245), (-53, -243), (-76, -252)], [7, 6.6, 7, 4.4, 0.1], "ac3224"
        )
        b.stroke([(-5, -242), (-19, -237), (-37, -238), (-52, -235)], [4, 3.2, 2, 0.1], "df5426")
        b.stroke([(-3, -238), (-104, 19)], [0.74, 1.2], INK)
        b.stroke([(-3, -228), (109, 36)], [0.6, 1], INK)
        b.stroke([(-3, -232), (-21, -221)], [1, 1.4], INK)
        b.stroke([(-3, -236), (33, -195)], 1, INK)
        b.stroke([(82, -26), (13, 34)], 1.1, INK)
        b.stroke([(-51, -18), (-89, 31)], [1.3, 0.6], INK)

        def rib(h, t):
            # A shallow rising curve draws all batten ends into a fan.
            a = h / 8
            xl = -21 - 32 * a**1.25
            xr = 33 + 56 * math.sin(a * 1.96)
            yl = -221 + (a**1.13) * 208
            yr = -195 + 169 * a
            return (xl + (xr - xl) * t, yl + (yr - yl) * t + 4 * np.sin(t * np.pi))

        def panel(h, t, u):
            x1, y1 = rib(h, t)
            x2, y2 = rib(h + 1, t)
            return x1 + (x2 - x1) * u + np.sin(np.pi * u) * t * 4, y1 + (y2 - y1) * u

        for h in range(8):
            t = np.linspace(0, 1, 36)
            top = np.array(rib(h, t)).T
            bottom = np.array(rib(h + 1, t)).T
            b.fill(np.vstack((top, panel(h, 1, 0.5), bottom[::-1])), "d84820")
            for l, rgt in zip(np.linspace(0, 1, 92)[:-1], np.linspace(0, 1, 92)[1:]):
                f = 0.6 * np.sin(l * 7 + 2.8) + 0.25 * np.sin(l * 14 + 2.5) + rng.uniform(-0.09, 0.09)
                shade = "ff9135" if f > 0 else "82171b"
                uv = np.linspace(0, 1, 7)
                left = np.array(panel(h, l, uv)).T
                right = np.array(panel(h, rgt + 0.004, uv)).T
                b.fill(np.vstack((left, right[::-1])), shade, min(1.0, abs(f) * 0.91))
            for v in np.arange(0, 0.32, 0.026):
                b.stroke(np.array(panel(h, t, v)).T, [1.6] * len(t), "6b1517", 0.089 * (1 - v * 3))
            for _ in range(35):
                u = rng.uniform(0, 1)
                b.stroke([panel(h, u, v) for v in (0, 0.45, 1)], [0.11, 0.37, 0.1], "ffe2a3", 0.42)
            b.stroke(top, np.linspace(1.75, 1.21, len(top)), "5d2117")
            b.stroke(top + [0, -0.95], 0.65, GOLD, 0.9)
            b.stroke([top[0], bottom[0]], 1.08, "6d2618")
            b.stroke([top[-1], panel(h, 1, 0.5), bottom[-1]], 0.96, "fd8738")
            if h % 2 == 0:
                b.stroke([top[0], (top[0, 0] - 14, top[0, 1] + 52), (-80, 25)], [0.5, 0.6, 0.86], INK, 0.78)
        b.stroke(bottom, 2.5, INK)
        b.stroke(bottom + [0, -1.6], 0.88, GOLD)
        b.stroke([(-3, -224), (-2, -148), (-2, -44), (-2, 25)], [1.45, 1.9, 2.5, 2.8], "70251a", 0.76)
        b.stroke([(-3, -235), (-4, -213), (-4, -119), (-5, -13)], [0.7, 1.6, 1.1, 0.62], "ffad47")
        for i in range(9):
            u, v = rib(i, 0)
            b.oval(u, v, 2, 1.4, INK)
            b.oval(u - 0.4, v - 0.4, 0.8, 0.6, "efb454")
        c.restore()

    # The boat sits in a quiet patch below the disk. Only the wake and
    # the reflected sail belong to the water surface in the moving shot.
    b.c.translate(1178, 806)
    sail(-101, 5, 0.645)
    sail(8, -1, 1.09)
    b.stroke([(5, -263), (189, 2)], [0.65, 0.85], INK)
    b.stroke([(7, -257), (164, 22)], [0.5, 0.8], INK)
    b.stroke([(-104, -141), (6, 36)], 0.74, INK)
    b.stroke([(107, 31), (218, -8)], [4.1, 1.45], INK)
    b.stroke([(116, 29), (218, -9)], [0.9, 0.45], GOLD)
    b.fill(
        [
            (-164, 14),
            (-137, 17),
            (-101, 24),
            (-61, 30),
            (25, 33),
            (103, 26),
            (155, 12),
            (187, 0),
            (176, 15),
            (151, 40),
            (126, 54),
            (68, 59),
            (-76, 57),
            (-128, 48),
        ],
        "0b252e",
    )

    def line(pts, w, shade, a=1):
        b.stroke(pts, w, shade, a)

    line(
        [(-168, 10), (-108, 23), (-36, 31), (34, 32), (108, 24), (163, 9), (189, -2)],
        [4, 3, 5, 4.3, 3, 3.1, 2],
        "142634",
    )
    line(
        [(-166, 13), (-111, 25), (-35, 32), (34, 34), (105, 26), (159, 12), (187, 1)],
        [1.6, 2.7, 1.5, 2, 2, 2.2, 0.5],
        GOLD,
    )
    line([(-151, 27), (-102, 38), (-24, 42), (64, 42), (128, 32), (172, 15)], [1, 4, 3.6, 3, 2, 1], "b34420")
    line([(-141, 35), (-78, 46), (24, 48), (104, 44), (141, 33)], [1.4, 1, 0.6, 1.5, 0.3], "efae47")
    for x in range(-130, 145, 11):
        b.oval(x, 37 - x * x * 0.00054, 1.25, 0.93, GOLD, 0.8)
    for x in range(-121, 115, 9):
        v = 29 - 0.00047 * x * x
        line([(x, v - 5), (x, v + 3)], 1.55, INK)
    line([(-124, 16), (-34, 23), (54, 24), (122, 15)], 1.4, INK)
    # Roof, gold lattice, hanging lanterns and the long sculling oar.
    for x, w, y in [(-78, 46, 9), (-132, 40, -1), (30, 52, 13)]:
        b.fill([(x, y), (x + w, y), (x + w, y + 19), (x, y + 19)], INK)
        for u in range(x + 2, x + w - 3, 6):
            b.fill([(u, y + 4), (u + 3, y + 4), (u + 3, y + 9), (u, y + 9)], "e49137")
        line(
            [
                (x - 10, y - 5),
                (x - 2, y - 1),
                (x + 4, y - 3),
                (x + w - 4, y - 4),
                (x + w + 3, y - 2),
                (x + w + 9, y - 6),
            ],
            [0.5, 3, 6, 6, 3, 0.8],
            INK,
        )
        line([(x - 7, y - 6), (x + 4, y - 5), (x + w - 3, y - 7), (x + w + 7, y - 6)], 1, GOLD)
        b.oval(x - 3, y + 5, 2, 3, "ce4322")
    line([(-114, 18), (-216, 63)], [2.2, 1], INK)
    line([(-168, 42), (-184, 51), (-219, 65)], [0.5, 3.4, 0.4], INK)
    b.oval(116, 7, 2.46, 2.8, INK)
    b.fill([(115, 7), (112, 14), (109, 21), (119, 20), (117, 12)], INK)
    b.fill([(110, 6), (116, 3), (122, 6.6)], "ac732d")
    line([(114, 10), (127, 14)], [1.6, 1.2], INK)
    line([(120, 5), (132, 27)], 0.9, INK)
    save("junk", b.pixels())


def river(s):
    rng = np.random.default_rng(812)
    b = Brush(s)
    # Sky reflection thins towards the shore. Curved broken strokes
    # preserve expanses of plain silk between clusters of reflected gold.
    for _ in range(3300):
        x = rng.uniform(-20, W + 20)
        y = rng.uniform(655, 1110)
        if np.sin(x * 0.021 + y * 0.115) + np.cos(y * 0.18) < -0.22 and rng.random() > 0.12:
            continue
        width = rng.exponential(20) + 2
        h = rng.uniform(0.34, 1.8) * ((y - 640) / 500 + 0.51)
        b.stroke(
            [(x - width, y - 0.6), (x, y), (x + width * 0.54, y + 0.31), (x + width, y - 0.21)],
            [0.01, h, h * 0.75, 0.05],
            rng.choice(["076375", "fbf2d6", "fff7da", "e8c37e"]),
            rng.uniform(0.13, 0.72),
        )
    for _ in range(1330):
        y = rng.uniform(640, 1080)
        x = rng.normal(1220, 35 + (y - 610) * 0.23)
        w = rng.exponential(14) + 1
        b.stroke(
            [(x - w, y - 0.24), (x, y), (x + w * 0.94, y - 0.4)],
            [0.05, rng.uniform(0.32, 2.9), 0.04],
            rng.choice(["fffadc", "fffbe4", "ffd477", "eaa24c"]),
            rng.uniform(0.29, 0.97),
        )
    # The moving boat projects its own reflection. Keep the still sky
    # broken up by the water, with the contact shadow on a separate pass.
    save("currents", b.pixels())
    for i in range(28):
        y = 864 + i**1.36
        x = 1179 + rng.normal(0, i * 0.92)
        w = rng.uniform(78, 213) / (1.0 + i * 0.069)
        b.stroke(
            [(x - w - 37, y - 1), (x - 0.52 * w, y), (x + 0.4 * w, y + 0.35), (x + w, y - 0.56)],
            [0.08, 2.26, 2.04, 0.1],
            "073844",
            0.61 - 0.019 * i,
        )
    for _ in range(372):
        y = rng.uniform(876, 1080)
        x = rng.normal(1192, 51 + (y - 876) * 0.12)
        w = rng.exponential(10) + 1.1
        b.stroke(
            [(x - w, y), (x, y - 0.24), (x + w, y + 0.3)],
            [0.09, rng.uniform(0.2, 3.4), 0.07],
            rng.choice(["b63222", "dd4b26", "fa8640", "891e22"]),
            rng.uniform(0.25, 0.78),
        )
    save("river", b.pixels())


def promontory(b, rng, ox, oy, scale, side, shade="103a43"):
    """Broken shale shelf and the thin dark line touching the river."""
    b.c.save()
    b.c.translate(ox, oy)
    b.c.scale(scale * side, scale)
    b.fill(
        [
            (-27, 12),
            (0, -16),
            (123, -70),
            (220, -39),
            (250, -28),
            (372, -18),
            (391, -6),
            (468, 1),
            (372, 3),
            (259, 8),
            (275, 13),
            (147, 13),
            (101, 27),
            (-20, 29),
        ],
        shade,
    )
    for _ in range(167):
        x = rng.uniform(0, 390)
        y = min(-6, (1 - x / 430) * rng.uniform(-91, -10) + rng.normal(0, 3))
        w = rng.uniform(2, 29)
        b.fill(
            [
                (x - w, y + 3),
                (x - w * 0.3, y),
                (x + w * 0.75, y + 2),
                (x + w, min(y + w, -2)),
                (x + w * 0.23, 1),
                (x - w, 1),
            ],
            rng.choice([shade, shade, "123a3d", "173f43"]),
            0.92,
        )
        b.stroke(
            [(x - w, y + 3), (x - w * 0.3, y), (x + w * 0.72, y + 2)],
            [0.12, 1.9, 0.2],
            GOLD,
            rng.uniform(0.13, 0.71),
        )
        for k in range(12):
            u = x + w * rng.uniform(-0.9, 0.79)
            v = y + rng.uniform(3, 9)
            b.stroke(
                [(u, v), (u - w * 0.15, (v + 2) * 0.66), (u + w * 0.12, 0.07 * v)],
                [0.12, rng.uniform(0.1, 1.7), 0.04],
                rng.choice(["cc924c", "113b35", "051c29"]),
                rng.uniform(0.14, 0.57),
            )
        if rng.random() < 0.22:
            h = rng.uniform(5, 59) * (1 - x / 448)
            b.stroke([(x, y + 6), (x - h * 0.14, y - h)], [2, 0.15], shade)
            for j in range(14):
                t = rng.uniform(0.2, 1.0)
                u = x - h * 0.14 * t + rng.normal(0, h * (1 - t) * 0.22)
                v = y - t * h
                b.oval(u, v, rng.uniform(2, 8) * (0.5 + 0.5 * (1 - t)), rng.uniform(1, 4), shade)
                b.oval(u, v - 2, rng.uniform(0.5, 2), 0.7, GOLD, 0.46)
    for _ in range(150):
        x = rng.uniform(1, 443)
        y = rng.exponential(11) - (x - 338) * 0.042 - 3.8
        w = 4 + rng.exponential(18)
        b.stroke(
            [(x - w, y), (x, y - 1), (x + w, y + 0.6)],
            [0.05, rng.uniform(0.24, 3.1), 0.1],
            rng.choice([shade, "fff0c7", shade, shade, GOLD]),
            rng.uniform(0.15, 0.94),
        )
    b.c.restore()


def banks(s):
    rng = np.random.default_rng(591)
    b = Brush(s)
    for x, y, k, d in [(0, 708, 1.62, 1), (W, 692, 1.16, -1), (W, 841, 0.73, -1)]:
        promontory(b, rng, x, y, k, d, "123a43" if k < 1 else "235056")
    save("bank", b.pixels())


def pine(s):
    rng = np.random.default_rng(127)
    b = Brush(s)
    b.c.save()
    b.c.translate(-17, 174)
    b.c.scale(0.86, 0.83)
    palette = ["0e302f", "132e2d", "11353a", "18423f"]

    def needles(x, y, w):
        # Dark clouds first, then the fan of needles and the tips of
        # the outermost needles catching a little warm side light.
        for i in range(31):
            xx = x + rng.normal() * w * 0.4
            yy = y + rng.normal() * w * 0.1 - 0.07 * (xx - x)
            r = rng.uniform(0.078, 0.26) * w
            shade = palette[rng.integers(4)]
            b.oval(xx, yy, r, r * 0.48, shade, 0.95)
            for j in range(24):
                a = rng.uniform(-3.2, 0.43)
                ll = r * rng.uniform(0.62, 1.37)
                u, v = xx + ll * np.cos(a), yy + ll * np.sin(a)
                b.stroke([(xx, yy + r * 0.19), (u, v)], [r * 0.165, 0.05], shade, 0.9)
                if rng.random() < 0.33:
                    b.oval(
                        u,
                        v,
                        rng.uniform(0.35, 1.73),
                        rng.uniform(0.24, 1.4),
                        rng.choice(["d2a854", "ffd485", "7e9444"]),
                        0.77,
                    )

    def branch(points, widths):
        from scipy.interpolate import CubicSpline

        steps = np.arange(len(points))
        curve = np.linspace(0, len(steps) - 1, len(steps) * 5)
        points = CubicSpline(steps, points, axis=0)(curve)
        points += rng.normal(0.0, 1.59, points.shape)
        widths = np.interp(curve, steps, widths) * rng.uniform(0.89, 1.17, len(curve))
        b.stroke(points, widths, "13272c")
        for index in range(len(points) - 1):
            a = np.array(points[index])
            d = np.array(points[index + 1]) - a
            n = np.array([d[1], -d[0]]) / np.linalg.norm(d)
            for _ in range(14):
                k = rng.uniform(-0.47, 0.49)
                u = rng.uniform(-0.04, 0.57)
                t = np.array([u, u + 0.17, u + rng.uniform(0.19, 0.7)])
                ws = widths[index] * (1 - t) + widths[index + 1] * t
                line = a + t[:, None] * d + (ws * k + rng.uniform(-0.22, 0.22))[:, None] * n
                b.stroke(
                    line,
                    [0.05, rng.uniform(0.5, 1.85), 0.01],
                    "efa755" if k > 0.35 else rng.choice(["081926", "7f6c47", "f6c881"]),
                    rng.uniform(0.13, 0.54),
                )

    branch(
        [
            (-46, 1089),
            (98, 997),
            (182, 962),
            (213, 901),
            (184, 847),
            (134, 822),
            (123, 780),
            (158, 735),
            (231, 669),
            (238, 637),
            (213, 594),
            (214, 527),
        ],
        [98, 86, 60, 54, 49, 36, 29, 22, 19, 15, 10, 1],
    )
    branch(
        [(125, 802), (217, 755), (309, 758), (408, 711), (453, 696), (534, 698), (577, 681)],
        [30, 24, 16, 10, 7, 4, 0.4],
    )
    branch([(215, 754), (258, 717), (276, 683), (343, 612), (357, 569)], [14, 10, 8, 3, 0.6])
    branch([(146, 751), (105, 717), (81, 656), (17, 626), (-14, 597)], [22, 13, 8, 6, 0.4])
    branch([(206, 647), (248, 608), (283, 531), (356, 507)], [12, 9, 4, 0.7])
    branch([(232, 631), (189, 596), (122, 563), (42, 567), (-17, 526)], [13, 11, 8, 6, 0.5])
    branch([(214, 585), (207, 529), (189, 481), (132, 478)], [9, 7, 4, 0.4])
    branch([(210, 553), (232, 510), (259, 459)], [6, 4, 0.42])
    branch([(307, 758), (382, 728), (441, 658), (415, 621)], [8, 6, 3, 0.4])
    branch([(176, 851), (277, 851), (321, 826), (390, 824)], [23, 9, 5, 0.4])
    branch([(307, 755), (351, 682), (393, 645), (467, 637)], [12, 8, 3, 0.4])
    branch([(238, 661), (168, 615), (140, 603)], [11, 5, 0.6])
    sprays = [
        (114, 676, 91),
        (33, 616, 114),
        (312, 559, 71),
        (207, 521, 104),
        (104, 546, 86),
        (267, 530, 94),
        (346, 492, 90),
        (191, 479, 83),
        (252, 467, 91),
        (350, 595, 76),
        (28, 534, 93),
        (444, 616, 79),
        (395, 650, 101),
        (468, 668, 73),
        (524, 685, 89),
        (555, 666, 65),
        (276, 685, 62),
        (370, 802, 79),
        (333, 801, 72),
        (186, 735, 53),
    ]
    for x, y, w in sprays:
        b.stroke([(x - w * 0.54, y + 30), (x - 6, y + 8), (x + w * 0.43, y - 3)], [5.3, 3, 0.1], "152e2a")
        needles(x, y, w)
    b.c.restore()
    promontory(b, rng, 0, 1087, 1.71, 1, "0c2a33")
    promontory(b, rng, 1922, 1091, 0.9, -1, "0c2833")
    for _ in range(215):
        x = rng.uniform(1555, 1965)
        y = 1100 - (x - 1555) * 0.2
        dx = rng.uniform(-65, 28)
        dy = rng.uniform(8, 142) * (1 + dx * 0.004)
        t = np.linspace(0, 1, 10)
        b.stroke(
            np.array([x + t * t * dx, y + 20 - t * (dy + 20)]).T,
            np.sin(t * math.pi) * rng.uniform(1.2, 4.3) + 0.23,
            "0a3131",
        )
    save("pine", b.pixels())


def birds(s):
    b = Brush(s)
    for x, y, w, d in [
        (830, 282, 29, 1),
        (911, 206, 36, -1),
        (989, 239, 22, 1),
        (788, 225, 16, -1),
        (1040, 173, 15, 1),
        (1089, 190, 10, -1),
        (756, 319, 12, 1),
    ]:
        pts = [
            (-1, -0.35),
            (-0.55, -0.35),
            (-0.27, -0.26),
            (0, 0.06),
            (0.29, -0.29),
            (0.52, -0.36),
            (1, -0.34),
        ]
        b.stroke(
            [(x + w * u, y + d * v * w - 0.14 * w * u) for u, v in pts],
            np.array([0.008, 0.071, 0.093, 0.158, 0.08, 0.07, 0.006]) * w,
            INK,
            0.98,
        )
        b.oval(x, y + d * w * 0.035, w * 0.15, w * 0.042, INK)
    save("flock", b.pixels())


if __name__ == "__main__":
    import sys

    n = int(sys.argv[1]) if len(sys.argv) > 1 else 2
    for paint in [junk, river, banks, pine, birds]:
        paint(n)
    composite()
