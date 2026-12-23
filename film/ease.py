"""Motion curves. Plain numpy, so the stage, the page artwork and the
sound can all ask where something is on a given frame and agree."""

import numpy as np


def ramp(t, a, b):
    """0 before a, 1 after b, a straight line between."""
    return np.clip((np.asarray(t, float) - a) / (b - a), 0, 1)


def smooth(x):
    return x * x * (3 - 2 * x)


def smoother(x):
    """Zero velocity and zero acceleration at both ends: how a hand moves."""
    return x * x * x * (x * (6 * x - 15) + 10)


def out(x, power=3.0):
    return 1 - (1 - x) ** power


def into(x, power=3.0):
    return x**power


def bezier(x, x1, y1, x2, y2):
    """The CSS cubic-bezier timing function, solved by Newton steps."""
    x = np.asarray(x, float)
    s = x.copy()
    for _ in range(8):
        f = 3 * x1 * s * (1 - s) ** 2 + 3 * x2 * s**2 * (1 - s) + s**3 - x
        d = 3 * x1 * (1 - s) ** 2 + 6 * (x2 - x1) * s * (1 - s) + 3 * (1 - x2) * s**2
        s = np.clip(s - f / np.maximum(d, 1e-4), 0, 1)
    return 3 * y1 * s * (1 - s) ** 2 + 3 * y2 * s**2 * (1 - s) + s**3


def glide(x):
    """Leaves quickly, arrives slowly. The default for anything on a desk."""
    return bezier(x, 0.22, 0.9, 0.18, 1.0)


def swing(x):
    """A long, even start and finish for camera moves."""
    return bezier(x, 0.62, 0.0, 0.2, 1.0)


def spring(t, start, response=24.0, damping=0.62):
    """Unit step through a damped spring. `response` is its period in frames."""
    s = np.maximum(np.asarray(t, float) - start, 0) * 2 * np.pi / response
    if damping >= 1:
        return 1 - np.exp(-s) * (1 + s)
    w = np.sqrt(1 - damping**2)
    return 1 - np.exp(-damping * s) * (np.cos(w * s) + damping / w * np.sin(w * s))


def track(t, keys, curve=smoother):
    """Values at key frames with one curve between each pair.

    A key is (frame, value) or (frame, value, curve for the move into it).
    """
    t = np.asarray(t, float)
    first = np.asarray(keys[0][1], float)
    result = np.broadcast_to(first, t.shape + first.shape).copy()
    for a, b in zip(keys, keys[1:]):
        f = b[2] if len(b) > 2 else curve
        x = f(ramp(t, a[0], b[0]))
        x = x.reshape(x.shape + (1,) * first.ndim)
        step = np.asarray(a[1], float) * (1 - x) + np.asarray(b[1], float) * x
        result = np.where((t >= a[0]).reshape(x.shape), step, result)
    return result


def flow(t, keys, tension=0.5):
    """A spline through (frame, value) keys that never stops in between."""
    t = np.asarray(t, float)
    at = np.array([k[0] for k in keys], float)
    v = np.array([k[1] for k in keys], float)
    m = np.zeros_like(v)
    for i in range(1, len(at) - 1):
        m[i] = (v[i + 1] - v[i - 1]) / (at[i + 1] - at[i - 1]) * 2 * tension
    i = np.clip(np.searchsorted(at, t, "right") - 1, 0, len(at) - 2)
    h = at[i + 1] - at[i]
    x = np.clip((t - at[i]) / h, 0, 1)
    shape = x.shape + (1,) * (v.ndim - 1)
    x, h = x.reshape(shape), h.reshape(shape)
    return (
        (1 + 2 * x) * (1 - x) ** 2 * v[i]
        + x * (1 - x) ** 2 * h * m[i]
        + x**2 * (3 - 2 * x) * v[i + 1]
        + x**2 * (x - 1) * h * m[i + 1]
    )


def bell(x):
    return np.exp2(-np.square(x))


def drift(t, seed, period=240.0):
    """Slow wandering in [-1, 1] that never repeats within a shot."""
    t = np.asarray(t, float) * 2 * np.pi / period
    a, b, c = np.random.default_rng(seed).uniform(0, 2 * np.pi, 3)
    return 0.55 * np.sin(t + a) + 0.3 * np.sin(1.618 * t + b) + 0.15 * np.sin(2.71 * t + c)
