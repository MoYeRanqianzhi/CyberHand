"""Softboxes painted onto the sky.

Glass has no color of its own. What makes it look expensive is what stands
around it, so each set gets a hand-placed ring of lights and black flags,
the way a product photographer would build one around a bottle.
"""

import cv2
import numpy as np
import OpenEXR

from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
W, H = 2048, 1024

u, v = np.meshgrid((np.arange(W) + 0.5) / W, 1 - (np.arange(H) + 0.5) / H)
azimuth = -(u - 0.5) * 2 * np.pi  # Cycles' own mapping: +x sits at u = 0.5
elevation = (v - 0.5) * np.pi
RAY = np.dstack([np.cos(elevation) * np.cos(azimuth), np.cos(elevation) * np.sin(azimuth), np.sin(elevation)])


def step(x, soft):
    x = np.clip(0.5 - x / soft, 0, 1)
    return x * x * (3 - 2 * x)


def box(az, el, wide, tall, soft=0.08, roll=0.0, fall=0.35):
    """A softbox seen in direction (az, el), sizes in degrees.

    The cloth is brightest near the lamp at its top and fades toward `fall`
    at the bottom. Flat boxes give glass flat, dead reflections.
    """
    az, el, roll = np.radians([az, el, roll])
    f = np.array([np.cos(el) * np.cos(az), np.cos(el) * np.sin(az), np.sin(el)])
    r = np.array([-np.sin(az), np.cos(az), 0])
    up = np.cross(f, r)
    r, up = np.cos(roll) * r + np.sin(roll) * up, np.cos(roll) * up - np.sin(roll) * r
    d = RAY @ f
    x, y = (RAY @ r) / np.maximum(d, 1e-3), (RAY @ up) / np.maximum(d, 1e-3)
    a, b = np.tan(np.radians(wide / 2)), np.tan(np.radians(tall / 2))
    mask = step(np.abs(x) - a, soft) * step(np.abs(y) - b, soft) * (d > 0.02)
    t = np.clip(0.5 + 0.5 * y / b, 0, 1)
    return mask, (fall + (1 - fall) * t**1.4) * (1 - 0.45 * np.clip(x / a, -1, 1) ** 2)


def lobe(az, el, width):
    """A broad glow with no edge, for walls and bounce light."""
    az, el = np.radians([az, el])
    f = np.array([np.cos(el) * np.cos(az), np.cos(el) * np.sin(az), np.sin(el)])
    return np.exp((RAY @ f - 1) / (1 - np.cos(np.radians(width))))


def lay(sky, shape, color, level=1.0):
    mask, tone = shape if isinstance(shape, tuple) else (shape, 1.0)
    color = np.asarray(color, float) * level * np.expand_dims(tone, -1)
    return sky * (1 - mask[..., None]) + color * mask[..., None]


def band(lo, hi, soft=6.0):
    e = np.degrees(elevation)
    return step(lo - e, soft) * step(e - hi, soft)


CYAN, AZURE = np.array([0.05, 0.80, 1.0]), np.array([0.05, 0.28, 1.0])
LILAC, PINK = np.array([0.62, 0.34, 1.0]), np.array([1.0, 0.36, 0.66])
WHITE = np.ones(3)


def pearl():
    """Bright field. White behind the glass, dark flags beside it to draw
    the edges, one cool and one warm strip to color them."""
    e = np.degrees(elevation)[..., None]
    sky = np.array([0.12, 0.14, 0.24]) + np.array([0.52, 0.55, 0.60]) * np.clip(e / 90, 0, 1) ** 1.3
    for az, el, width, color, level in (
        (-60, 30, 34, (0.55, 0.62, 1.0), 0.42), (60, 24, 30, (1.0, 0.72, 0.90), 0.40),
        (120, 34, 34, (0.45, 0.85, 1.0), 0.45), (-150, 22, 26, (0.72, 0.62, 1.0), 0.38)):
        sky = sky + lobe(az, el, width)[..., None] * np.array(color) * level
    sky = lay(sky, band(-90, 6, 20), (0.90, 0.92, 0.97))
    sky = lay(sky, band(66, 90, 40), WHITE, 1.35)
    sky = lay(sky, box(-118, 50, 50, 24, 0.16, fall=0.2), WHITE, 4.2)
    sky = lay(sky, box(172, 28, 15, 62, 0.10, fall=0.15), CYAN, 4.4)
    sky = lay(sky, box(147, 22, 6, 54, 0.05, fall=0.1), AZURE, 2.6)
    sky = lay(sky, box(8, 30, 15, 64, 0.10, fall=0.15), LILAC, 4.2)
    sky = lay(sky, box(33, 24, 6, 50, 0.05, fall=0.1), PINK, 2.6)
    sky = lay(sky, box(-60, 26, 3, 60, 0.03, fall=0.2), WHITE, 2.4)
    return sky


def night():
    """Dark field. Only thin strips, so black stays black and rims burn."""
    sky = np.full((H, W, 3), (0.0015, 0.002, 0.005))
    sky = sky + lobe(90, 10, 40)[..., None] * np.array([0.003, 0.005, 0.014])
    sky = lay(sky, box(178, 24, 9, 86, 0.10, fall=0.1), CYAN, 7.0)
    sky = lay(sky, box(2, 30, 9, 86, 0.10, fall=0.1), LILAC, 7.0)
    sky = lay(sky, box(90, 62, 60, 9, 0.12), WHITE, 3.6)
    sky = lay(sky, box(-90, 78, 40, 8, 0.12), WHITE, 1.6)
    return sky


def dusk():
    """Blue hour. A warm horizon, a deep zenith and three long lamps."""
    e = np.clip(np.degrees(elevation) / 90, -1, 1)[..., None]
    sky = np.array([0.010, 0.016, 0.07]) + np.array([0.30, 0.13, 0.46]) * np.exp(-((e - 0.04) / 0.20) ** 2)
    sky = sky + lobe(90, 6, 34)[..., None] * np.array([0.95, 0.36, 0.50]) * 0.9
    sky = sky + lobe(150, 24, 30)[..., None] * np.array([0.08, 0.36, 1.0]) * 0.7
    sky = sky + lobe(30, 24, 30)[..., None] * np.array([0.62, 0.22, 1.0]) * 0.7
    sky = lay(sky, box(-120, 40, 9, 70, 0.08, fall=0.1), CYAN, 5.0)
    sky = lay(sky, box(-62, 40, 9, 70, 0.08, fall=0.1), PINK, 4.2)
    sky = lay(sky, box(-90, 66, 60, 8, 0.10), WHITE, 5.0)
    return sky


def write(name, sky):
    path = ROOT / ".cache" / "env" / f"{name}.exr"
    path.parent.mkdir(parents=True, exist_ok=True)
    head = {"type": OpenEXR.scanlineimage, "compression": OpenEXR.ZIP_COMPRESSION}
    OpenEXR.File(head, {"RGB": np.ascontiguousarray(sky.astype(np.float16))}).write(str(path))


if __name__ == "__main__":
    for make in (pearl, night, dusk):
        write(make.__name__, make())
    print("environments written")
