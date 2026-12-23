"""Color shared by the crystal, its shadow, the titles and the grade."""

import numpy as np

# Linear light. The first two come from pointer.rs, the rest extend the same
# sweep so that a larger surface has somewhere to go.
CYAN = (0.006, 0.84, 1.0)
AZURE = (0.02, 0.22, 1.0)
LILAC = (0.60, 0.27, 1.0)
PINK = (1.0, 0.22, 0.62)
STOPS = [(0.0, CYAN), (0.36, AZURE), (0.70, LILAC), (1.0, PINK)]

# The ten colors CyberHand assigns to agents (cursor/mod.rs), put in rainbow
# order. A cursor on white needs ink, a beam in the dark needs light, so
# `AGENTS` raises each one to full brightness and keeps its hue.
_CODES = ["af3542", "c2410c", "986300", "498023", "007963", "007b9d", "2563eb", "4656ae", "8743d2", "c52b65"]


def _light(code, vivid=1.35):
    c = np.array([int(code[i : i + 2], 16) for i in (0, 2, 4)]) / 255
    c = np.where(c <= 0.04045, c / 12.92, ((c + 0.055) / 1.055) ** 2.4)
    c = (c / c.max()) ** vivid
    return tuple(c)


AGENTS = [_light(c) for c in _CODES]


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
