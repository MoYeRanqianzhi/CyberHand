"""Color shared by the crystal, its shadow, the titles and the grade."""

import numpy as np

# Linear light. The first two come from pointer.rs, the rest extend the same
# sweep so that a larger surface has somewhere to go.
CYAN = (0.006, 0.84, 1.0)
AZURE = (0.02, 0.22, 1.0)
LILAC = (0.60, 0.27, 1.0)
PINK = (1.0, 0.22, 0.62)
STOPS = [(0.0, CYAN), (0.36, AZURE), (0.70, LILAC), (1.0, PINK)]


def sweep(x):
    """The gradient from the tip of the pointer (0) to its tail (1)."""
    x = np.clip(x, 0, 1)
    at = [s for s, _ in STOPS]
    out = np.stack([np.interp(x, at, [c[i] for _, c in STOPS]) for i in range(3)], -1)
    return out


def stained(origin, extent, size=(192, 256), depth=0.82, reach=(12.5, -12.0)):
    """The colored sheet as a filter: hue in RGB, coverage in alpha."""
    w, h = size
    ys = origin[1] + (np.arange(h) + 0.5) / h * extent[1]
    t = (ys - reach[0]) / (reach[1] - reach[0])
    t = np.clip(t, 0, 1) ** 2 * (3 - 2 * np.clip(t, 0, 1))
    hue = np.repeat(sweep(t)[:, None], w, 1)
    return np.dstack([hue, np.full((h, w), depth)]).astype("f4")
