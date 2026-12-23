"""One-line lettering: words as the path of a pen, in drawing order.

Each stroke is a polyline in a box ten units tall. The Chinese character
follows the order taught in school, so anyone who can write it will nod.
"""

import numpy as np


def arc(center, radius, start, stop, n=40):
    a = np.radians(np.linspace(start, stop, n))
    return np.column_stack([center[0] + radius * np.cos(a), center[1] + radius * np.sin(a)])


def corner(points, radius=0.55, n=10):
    """Round the turns of a polyline, the way a pen would take them."""
    p = [np.array(q, float) for q in points]
    out = [p[0]]
    for a, b, c in zip(p, p[1:], p[2:]):
        u, v = (a - b) / np.linalg.norm(a - b), (c - b) / np.linalg.norm(c - b)
        s = np.linspace(0, 1, n)[:, None]
        out += list((1 - s) ** 2 * (b + u * radius) + 2 * s * (1 - s) * b + s**2 * (b + v * radius))
    return np.array(out + [p[-1]])


def even(points, step=0.05):
    """Resample to a constant step, so speed along the pen is speed on screen."""
    p = np.asarray(points, float)
    d = np.concatenate([[0], np.cumsum(np.linalg.norm(np.diff(p, axis=0), axis=1))])
    keep = np.concatenate([[True], np.diff(d) > 1e-9])
    n = max(int(d[-1] / step), 2)
    s = np.linspace(0, d[-1], n)
    return np.column_stack([np.interp(s, d[keep], p[keep, i]) for i in range(p.shape[1])])


HUA = [
    [(1.2, 9.2), (8.8, 9.2)],
    [(2.9, 7.4), (2.9, 3.2)],
    corner([(2.9, 7.4), (7.1, 7.4), (7.1, 3.2)]),
    [(2.9, 5.3), (7.1, 5.3)],
    [(5.0, 7.4), (5.0, 3.2)],
    [(2.9, 3.2), (7.1, 3.2)],
    corner([(1.2, 6.5), (1.2, 1.1), (8.8, 1.1)]),
    [(8.8, 6.5), (8.8, 0.6)],
]


def draw_word():
    s = []
    s.append([(0, 0.6), (0, 8.6)])
    s.append(np.vstack([[(0, 8.6)], [(2.4, 8.6)], arc((2.4, 4.6), 4.0, 90, -90), [(0, 0.6)]]))
    x = 9.0
    s.append(np.vstack([[(x, 5.9), (x, 0.6)]]))
    s.append(np.vstack([[(x, 3.0)], arc((x + 2.5, 3.4), 2.5, 180, 82)]))
    x = 16.0
    s.append(arc((x, 3.25), 2.65, 40, 398, 70))
    s.append([(x + 2.65, 5.9), (x + 2.65, 0.6)])
    x = 20.9
    s.append(corner([(x, 5.9), (x + 1.75, 0.6), (x + 3.5, 5.9), (x + 5.25, 0.6), (x + 7.0, 5.9)], 0.35))
    return s


# strokes, center of the closing dot, width of the whole word
WORDS = {"zh": (HUA, (11.6, 1.25), 12.6), "en": (draw_word(), (29.9, 0.95), 30.6)}
