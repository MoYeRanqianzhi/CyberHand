"""Synchronous foley for glass, silk, the wet brush and the edit keys.

The click and snap track is driven by the same contact times as the
render. Environmental beds and the music have independent stereo spaces.
"""

import numpy as np
from scipy import ndimage
from scipy.io import wavfile

from choreography import INSERTS, hold
from ink import solo
from orchestra import (
    CACHE,
    RATE,
    TAU,
    Stage,
    amp,
    ease,
    filter_band,
    phase,
    timeline,
    write,
)


def drop(s, start, pitch, db, pan):
    t = timeline(0.43)
    # The air cavity rises through the drop and closes. A high band of
    # water noise masks the very beginning of this short glissando.
    f = pitch * (1.0 - 0.41 * np.exp(-t / 0.018) + 0.11 * np.sin(t * 16.0))
    y = np.sin(phase(t, f)) * np.exp(-t / 0.054) * ease(t, 0.0, 0.0027)
    y += s.air(t, 1410.0, 5720.0) * 0.18 * np.exp(-t / 0.012)
    s.add(start, y, db, pan, 0.31)


def wind(s, start, duration, level, k):
    t = timeline(duration)
    for side in (-1, 1):
        u = s.rng.uniform(0, TAU)
        body = s.air(t, 124, 634) * 0.64 + s.air(t, 1044, 2950) * 0.27
        air = 0.22 * s.air(t, 4320, 9160)
        gate = 0.65 + 0.2 * np.sin(t * 2.34 + u) + 0.14 * np.sin(t * 5.17 + u)
        bed = (body * gate + air * (1.0 - gate)) * ease(t, 0.0, k) * ease(t, duration, duration - k)
        s.add(start, bed, level, side * 0.78, 0.13)


def click(s, at, pitch, db, pan):
    t = timeline(0.15)
    case = np.sin(phase(t, pitch)) + 0.38 * np.sin(phase(t, 2.61 * pitch))
    nail = s.air(t, 2100, 8600) * np.exp(-t / 0.003) * 0.74
    y = case * np.exp(-t / 0.014) + nail
    s.add(at, y, db, pan, 0.14)


def studio(s):
    wind(s, -0.4, 5.42, -33.0, 1.24)
    s.sweep(1.58, 1.78, -26, -0.44)
    s.sweep(1.59, 1.57, -28, 0.43, False)
    drop(s, 3.6, 1174, -26, -0.34)
    s.sweep(4.8, 0.642, -19, 0.41)
    s.sweep(4.801, 0.821, -23, -0.38, False)
    wind(s, 4.19, 9.33, -38.0, 0.94)
    s.sweep(7.29, 0.57, -32, -0.52)
    s.sweep(10.68, 0.63, -33, 0.42)
    click(s, 12.818, 613, -30, 0.36)
    s.bell(12.83, 81, -28, 0.39, 0.94)
    s.sweep(13.192, 0.672, -24, 0.28)
    s.sweep(13.205, 0.67, -27, -0.42, False)


def paper(s):
    for i, stroke in enumerate(solo()):
        d = stroke.b - stroke.a
        t = timeline(d + 0.092)
        x = t / d
        press = stroke.sample(np.clip(x, 0, 1))[:, 2].astype(np.float32)
        velocity = np.maximum(0.1, 1.0 - 0.64 * np.cos(TAU * x))
        # Fibres part at the edge of the brush in short irregular bursts.
        gristle = 0.43 + 0.29 * np.sin(t * (42 + i * 2.5)) + 0.18 * np.sin(t * 77.3)
        grain = s.air(t, 1620, 5220) * (0.41 + 0.59 * gristle)
        rub = s.air(t, 250, 1150) * 0.61
        y = (grain + rub) * ease(t, 0.0, 0.027) * ease(t, d + 0.064, d - 0.066)
        y *= velocity**0.44 * (0.39 + 0.76 * np.clip(press / 24, 0.07, 1.0))
        pan = 0.48 * np.sin(i * 1.43 - 0.8)
        s.add(stroke.a, y, -27.8 if i in [0, 3, 7, 11] else -32.1, pan, 0.119)
    for at, n, db, pan in [
        (13.38, 590, -22, -0.29),
        (16.86, 880, -26, 0.09),
        (19.25, 659, -26, -0.15),
        (22.94, 990, -28, -0.15),
        (23.56, 587, -29, 0.2),
    ]:
        drop(s, at, n, db, pan)
    s.sweep(16.79, 0.49, -26, 0.61)
    s.sweep(19.20, 0.61, -27, -0.45)
    s.sweep(24.74, 1.19, -21, -0.3)
    s.sweep(24.8, 1.18, -23, 0.44, False)


def mixdesk(s):
    # The hand picks up a clip with a single dry contact. A deeper
    # strike locks the edit to the tuned mallet on the music track.
    for i, item in enumerate(INSERTS):
        a, b = item[:2]
        start = (hold(a, item)[0] - 960) / 1350
        end = (hold(b, item)[0] - 960) / 1400
        click(s, a, 563 + 31 * i, -23, start)
        click(s, b, 313 + i * 9, -16, end)
        click(s, b + 0.022, 1411 - i * 57, -22, end)
    rng = s.rng
    for a, b, x in [
        (25.81, 26.09, 0.46),
        (26.86, 27.19, -0.14),
        (28.51, 28.93, -0.51),
        (29.18, 29.64, 0.24),
        (30.32, 30.8, -0.31),
        (32.75, 33.24, 0.32),
        (34.04, 34.34, -0.3),
    ]:
        for t in np.arange(a, b, 0.149):
            click(
                s,
                t + rng.uniform(-0.011, 0.009),
                rng.uniform(484, 1522),
                rng.uniform(-36.0, -28.0),
                x + rng.uniform(-0.18, 0.18),
            )
    for a, b, db, pan in [
        (26.03, 1.12, -27, 0.23),
        (28.33, 0.63, -27, 0.23),
        (31.46, 0.744, -25, -0.28),
        (34.75, 1.15, -23, 0.42),
    ]:
        s.sweep(a, b, db, pan)
    s.sweep(35.57, 0.713, -18, -0.32)
    s.sweep(35.61, 0.926, -22, 0.31, False)


def compare(s):
    # Tiny contacts travel with the engraved lines in groups of three.
    for i, onset in enumerate([35.897, 36.80, 37.544, 39.21, 40.408]):
        for k in range(3):
            click(s, onset + 0.075 * k, 760 + 317 * k, -25 - 3 * k, (-1) ** i * 0.47)
    s.sweep(38.384, 0.96, -22, 0.32)
    s.sweep(38.392, 0.73, -24, -0.46, False)
    s.sweep(41.574, 1.16, -19, -0.36)
    s.sweep(41.608, 1.092, -21, 0.41, False)
    # The radial sweep is a flutter of individual hinged leaves. Panning
    # follows the approaching row and its subsequent passage behind us.
    for t in np.linspace(0.0, 1.0, 51):
        u = 0.49 * t + 0.51 * t * t
        click(
            s,
            41.696 + u * 3.765,
            326 + 911 * (1.0 - t),
            -36.0 + 5.0 * np.cos(t * 6.0),
            0.68 * np.cos(t * 10.0),
        )
    s.sweep(43.406, 0.946, -27, 0.21)
    s.sweep(46.10, 1.24, -20, 0.29)
    s.sweep(46.12, 1.37, -24, -0.41, False)


def water(s):
    wind(s, 45.64, 13.61, -31, 1.83)
    # Each small crest has its own period and band of air bubbles. The
    # near-water bed follows the camera down past the stern to the wake.
    rng = s.rng
    for i in range(13):
        a = 48.14 + i * 0.49
        d = rng.uniform(0.59, 1.5)
        t = timeline(d)
        y = s.air(t, 263.0, 2100) * 0.62 + s.air(t, 2289, 6790) * 0.26
        y *= ease(t, 0.0, d * 0.29) * ease(t, d, d * 0.39)
        y *= 0.74 + 0.13 * np.sin(t * 54.23) + 0.17 * np.cos(21.078 * t + 0.39 * i)
        db = -38.0 + 9.0 * np.exp(-(((a - 50.35) / 1.8) ** 2))
        s.add(a, y, db, rng.uniform(-0.88, 0.88), 0.04)
    for i in range(111):
        at = rng.normal(50.90, 1.205)
        drop(s, at, rng.uniform(441, 1890), rng.uniform(-54, -45), rng.uniform(-0.77, 0.77))
    for j in range(5):
        t = timeline(0.54)
        y = s.air(t, 244, 1300) * ease(t, 0.0, 0.17) * ease(t, 0.53, 0.16)
        s.add(46.98 + j * 0.237, y, -36 + 0.47 * j, -0.67 + 0.2 * j, 0.24)
    s.sweep(49.92, 1.32, -28, -0.29)
    s.sweep(55.33, 1.267, -27, 0.19)
    s.sweep(55.35, 0.84, -28, -0.28, False)
    drop(s, 55.985, 1174, -30, -0.04)


def mix():
    music = wavfile.read(CACHE / "music.wav")[1]
    sync = wavfile.read(CACHE / "foley.wav")[1]
    t = timeline()
    # The move through the glass gains weight toward the edit. Let the
    # first brushstroke speak in a quieter space and lift the final vista.
    ride = np.interp(
        t,
        [0, 2.4, 4.8, 11.8, 12.9, 13.2, 16.3, 19.2, 23.9, 24.68, 24.8,
         33.2, 34.9, 35.55, 35.6, 40.4, 44.5, 46.17, 46.4, 53.0, 55.48, 56.0, 59.8],
        [-0.8, -0.8, -0.3, -0.3, -1.6, -1.3, -1.3, 0.0, 0.5, -1.4, 0.9,
         0.8, 0.0, -3.0, 1.1, 0.65, 0.3, -1.7, 1.25, 1.0, -0.2, -0.5, -3.4],
    )
    track = music * amp(ride[:, None]) + sync * amp(-3.0)
    # Use broad parallel bands for the small contact sounds. Preserve
    # the stereo position of a strike by sharing one peak detector.
    track += 0.27 * filter_band(track, 1750, 16200, order=1)
    track *= amp(6.25)
    # A centred 24 ms peak window sees 12 ms ahead. Two 10 ms smoothing
    # passes keep a 2 ms margin on each side of every protected peak.
    peak = np.max(abs(track), axis=1)
    ahead = ndimage.maximum_filter1d(peak, round(0.024 * RATE))
    gain = np.minimum(1.0, amp(-1.65) / np.maximum(1.0e-9, ahead))
    for _ in range(2):
        gain = ndimage.uniform_filter1d(gain, round(0.010 * RATE))
    print(f"Minimum limiter gain {20*np.log10(np.min(gain)):.2f} dB", flush=True)
    track *= gain[:, None]
    track *= ease(t, 0.0, 0.004)[:, None]
    write("mix", track)


if __name__ == "__main__":
    sound = Stage(65435)
    for scene in (studio, paper, mixdesk, compare, water):
        scene(sound)
    write("foley", sound.master(1.53))
    mix()
