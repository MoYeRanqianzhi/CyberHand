"""The orchestra: recorded notes, a few synthesizers and a small studio.

Everything is written into buses at an exact time and mixed at the end, so
the score reads like a score and never touches samples. The acoustic notes
are the CC0 recordings in assets/instruments. Glass, clicks and keys are
built from their resonances, because they have to sound like this film.
"""

from functools import lru_cache
from pathlib import Path

from numba import njit
import numpy as np
from scipy import signal
from scipy.ndimage import map_coordinates
import soundfile as sf

ROOT = Path(__file__).resolve().parents[1]
RATE = 48000
TAU = 2 * np.pi


def gain(db):
    return 10 ** (np.asarray(db, float) / 20)


def hertz(note):
    return 440.0 * 2 ** ((note - 69) / 12)


def clock(seconds):
    return np.arange(int(seconds * RATE)) / RATE


def fade(n, first, last):
    """An envelope of `n` samples with soft ends, lengths in seconds."""
    env = np.ones(n)
    a, b = min(int(first * RATE), n), min(int(last * RATE), n)
    if a:
        env[:a] *= 0.5 - 0.5 * np.cos(np.pi * np.arange(a) / a)
    if b:
        env[n - b :] *= 0.5 + 0.5 * np.cos(np.pi * np.arange(b) / b)
    return env


def band(x, low, high, order=2):
    """Band-pass, or just one side of it when the other is None."""
    if low and high:
        sos = signal.butter(order, [low, high], "bandpass", fs=RATE, output="sos")
    elif low:
        sos = signal.butter(order, low, "highpass", fs=RATE, output="sos")
    else:
        sos = signal.butter(order, high, "lowpass", fs=RATE, output="sos")
    return signal.sosfilt(sos, x, axis=0)


@njit(cache=True)
def moving_filter(x, cutoff, q):
    """A state-variable low-pass whose cutoff follows a curve."""
    out = np.empty_like(x)
    low = mid = 0.0
    for i in range(len(x)):
        g = np.tan(np.pi * min(cutoff[i], 20000.0) / 48000.0)
        k = 1.0 / q
        a = 1.0 / (1.0 + g * (g + k))
        v3 = x[i] - low
        v1 = a * mid + g * a * v3
        v2 = low + g * v1
        mid, low = 2 * v1 - mid, 2 * v2 - low
        out[i] = v2
    return out


class Bus:
    """One stereo track with sends to the two rooms."""

    def __init__(self, seconds, seed=1):
        self.dry = np.zeros((int(seconds * RATE) + RATE, 2))
        self.hall = np.zeros_like(self.dry)
        self.room = np.zeros_like(self.dry)
        self.rng = np.random.default_rng(seed)

    def add(self, at, x, db=0.0, pan=0.0, hall=0.0, room=0.0):
        """`pan` runs from -1 to 1 with constant power."""
        start = int(round(at * RATE))
        if start < 0:
            x, start = x[-start:], 0
        n = min(len(x), len(self.dry) - start)
        if n <= 0:
            return
        x = x[:n]
        a = (pan + 1) * np.pi / 4
        left, right = np.cos(a) * np.sqrt(2), np.sin(a) * np.sqrt(2)
        if x.ndim == 1:
            x = np.column_stack([x * left, x * right])
        else:
            x = x * [min(left, 1.0) if pan > 0 else 1.0, min(right, 1.0) if pan < 0 else 1.0]
        x = x * gain(db)
        self.dry[start : start + n] += x
        if hall:
            self.hall[start : start + n] += x * hall
        if room:
            self.room[start : start + n] += x * room


# --- recorded notes -----------------------------------------------------------


LEAD = 0.006  # every struck or plucked recording speaks this long after its start


@lru_cache(None)
def takes(name):
    """All recordings of an instrument, each leveled by its loudest 50 ms.

    Players and engineers leave a different amount of air before the note.
    Cutting it to the same few milliseconds puts everyone on the beat.
    """
    out = {}
    for path in (ROOT / "assets" / "instruments").glob(f"{name}-*.wav"):
        x, _ = sf.read(path)
        x = x if x.ndim == 2 else np.column_stack([x, x])
        if name not in ("violin", "cello"):
            quick = np.sqrt(np.convolve((x**2).mean(1), np.ones(240) / 240, "same"))
            onset = int(np.argmax(quick > 0.42 * quick.max()))
            x = x[max(0, onset - int(LEAD * RATE)) :]
        loud = np.sqrt(np.convolve((x**2).mean(1), np.ones(2400) / 2400, "same").max())
        out[int(path.stem.split("-")[1])] = x / loud * 0.2
    return out


@lru_cache(4096)
def note(name, pitch, length, release=0.12):
    """One recorded note moved to `pitch`. Long notes on bowed strings are
    held by crossfading through the steady part of the recording."""
    have = takes(name)
    near = min(have, key=lambda k: abs(k - pitch))
    x, ratio = have[near], 2 ** ((pitch - near) / 12)
    need, attack, start = length + release, 0.002, 0.0
    if name in ("violin", "cello"):
        # These players swell for half a second. Short notes come in later
        # in the recording, or a melody would always trail the beat.
        start, attack = (0.75, 0.045) if length < 1.2 else (0.35, 0.09)
        x = _sustain(x, (need + start) * ratio + 0.2)
    n = int(min(need, (len(x) / RATE - start) / ratio - 0.01) * RATE)
    at = np.arange(n) * ratio + start * RATE
    y = np.column_stack([map_coordinates(x[:, c], [at], order=3, mode="constant") for c in (0, 1)])
    return y * fade(n, attack, min(release, need))[:, None]


def _sustain(x, seconds):
    """Loop between 1.2 s and 3.6 s with crossfades of 0.6 s."""
    a, b, blend = int(1.2 * RATE), int(3.6 * RATE), int(0.6 * RATE)
    out = [x[:b]]
    have = b
    rise = np.sqrt(np.linspace(0, 1, blend))[:, None]
    while have < seconds * RATE:
        loop = x[a:b].copy()
        tail = out[-1][-blend:].copy()
        out[-1] = out[-1][:-blend]
        loop[:blend] = loop[:blend] * rise + tail * rise[::-1]
        out.append(loop)
        have += b - a - blend
    return np.vstack(out)


# --- glass, the voice of the pointer --------------------------------------------


@lru_cache(4096)
def glass(pitch, length=1.6, hard=0.5):
    """A tapped glass. Its overtones are not harmonic, which is what makes
    it glass, so they stay quiet and die first."""
    t = clock(length)
    f = hertz(pitch)
    y = np.zeros(len(t))
    for ratio, level, decay in ((1.0, 1.0, 1.0), (2.0, 0.30, 0.62), (2.76, 0.26 * hard, 0.34), (4.07, 0.16 * hard, 0.22), (5.43, 0.13 * hard, 0.14), (8.93, 0.08 * hard, 0.07)):
        if f * ratio > 17000:
            continue
        tau = 0.62 * decay * (440 / f) ** 0.35 * (length / 1.6) ** 0.5
        # Two modes a hair apart give the slow shimmer of a real vessel.
        y += level * np.exp(-t / tau) * (np.sin(TAU * f * ratio * t) + 0.5 * np.sin(TAU * f * ratio * 1.0016 * t + 0.7))
    rng = np.random.default_rng(int(pitch * 7))
    tick = band(rng.standard_normal(len(t)), 3200, 9500) * np.exp(-t / 0.0022)
    y = y * 0.16 + tick * 0.10 * hard
    return y * fade(len(t), 0.0008, 0.05)


# --- synthesizers ---------------------------------------------------------------


@lru_cache(512)
def pad(pitch, length, bright=0.5, attack=0.5, release=0.9):
    """A warm chord tone: seven slightly detuned voices under a slow filter."""
    t = clock(length + release)
    f = hertz(pitch)
    rng = np.random.default_rng(int(pitch * 13 + length * 100))
    out = np.zeros((len(t), 2))
    for i in range(7):
        cents = (i - 3) * 3.4 + rng.uniform(-1, 1)
        wobble = 1 + 0.0009 * np.sin(TAU * rng.uniform(0.10, 0.32) * t + rng.uniform(0, TAU))
        phase = TAU * np.cumsum(f * 2 ** (cents / 1200) * wobble) / RATE + rng.uniform(0, TAU)
        voice = np.zeros(len(t))
        for h in range(1, 17):
            if f * h > 9000:
                break
            voice += np.sin(h * phase) / h**1.25
        a = (0.12 + 0.76 * i / 6) * np.pi / 2
        out += np.column_stack([voice * np.cos(a), voice * np.sin(a)])
    move = 0.5 - 0.5 * np.cos(TAU * t / (length + release))
    cutoff = 260 + (500 + 3300 * bright) * (0.35 + 0.65 * move)
    out = np.column_stack([moving_filter(np.ascontiguousarray(out[:, c]), cutoff, 0.7) for c in (0, 1)])
    return out * 0.045 * fade(len(t), attack, release)[:, None]


@lru_cache(512)
def bass(pitch, length, bite=0.5):
    """A round low note with a plucked front that small speakers can hear."""
    t = clock(length + 0.09)
    f = hertz(pitch)
    phase = TAU * f * t
    low = np.sin(phase) + 0.16 * np.sin(2 * phase)
    saw = sum(np.sin(h * phase) / h for h in range(1, 24) if f * h < 7000)
    cutoff = 130 + (300 + 1500 * bite) * np.exp(-t / 0.085)
    front = moving_filter(saw, cutoff, 1.1)
    y = np.tanh((0.44 * low + 0.70 * front) * 1.25)
    return y * 0.30 * fade(len(t), 0.004, 0.085) * (0.72 + 0.28 * np.exp(-t / 0.18))


@lru_cache(8)
def kick(tone=55.0, length=0.30):
    """Soft and short, tuned to A so that it sits in every chord in D."""
    t = clock(length)
    pitch = tone + 118 * np.exp(-t / 0.013) + 32 * np.exp(-t / 0.05)
    y = np.sin(TAU * np.cumsum(pitch) / RATE) * np.exp(-t / 0.098)
    rng = np.random.default_rng(5)
    y += 0.34 * band(rng.standard_normal(len(t)), 1800, 7000) * np.exp(-t / 0.0028)
    return np.tanh(y * 1.5) * 0.62 * fade(len(t), 0.0004, 0.08)


@lru_cache(8)
def snap(seed=0):
    """Two hands and a little air: the backbeat of a film about a hand."""
    t = clock(0.34)
    rng = np.random.default_rng(20 + seed)
    air = np.column_stack([band(rng.standard_normal(len(t)), 1300, 7800) for _ in (0, 1)])
    body = np.exp(-t / 0.030) + 0.55 * np.exp(-np.maximum(t - 0.011, 0) / 0.012) * (t > 0.011)
    y = air * (body * 0.20)[:, None]
    clap = takes("hands")[seed % 2]
    n = min(len(clap), len(y))
    y[:n] += clap[:n] * 0.85
    return y * fade(len(t), 0.0004, 0.1)[:, None]


# --- the things a hand touches ------------------------------------------------------


def _strike(t, at, modes, noise, rng):
    """A small object struck once: a burst of noise and its resonances."""
    s = np.maximum(t - at, 0)
    on = t >= at
    y = np.zeros(len(t))
    for f, level, tau in modes:
        y += level * np.sin(TAU * f * s) * np.exp(-s / tau)
    low, high, level, tau = noise
    return on * (y + level * band(rng.standard_normal(len(t)), low, high) * np.exp(-s / tau))


@lru_cache(64)
def click(seed=0, weight=0.5):
    """A mouse button: the press, and 78 ms later the lighter release."""
    t = clock(0.20)
    rng = np.random.default_rng(100 + seed)
    k = rng.uniform(0.94, 1.07)
    down = _strike(t, 0.0, [(190 * k, 0.55 * weight, 0.016), (1720 * k, 0.50, 0.0065), (3380 * k, 0.42, 0.0042), (5600 * k, 0.22, 0.0028)], (2200, 12000, 0.85, 0.0019), rng)
    up = _strike(t, 0.078, [(2150 * k, 0.26, 0.005), (4300 * k, 0.24, 0.003)], (3000, 13000, 0.42, 0.0016), rng)
    return (down + up) * 0.34 * fade(len(t), 0.0002, 0.03)


@lru_cache(64)
def key(seed=0, size=1.0):
    """A keycap bottoming out on a heavy board, then coming back up."""
    t = clock(0.34)
    rng = np.random.default_rng(200 + seed)
    k = rng.uniform(0.95, 1.06) / size
    down = _strike(t, 0.0, [(118 * k, 0.75, 0.034), (262 * k, 0.62, 0.026), (640 * k, 0.36, 0.013), (1480 * k, 0.20, 0.007), (2900 * k, 0.12, 0.004)], (900, 6500, 0.42, 0.0040), rng)
    up = _strike(t, 0.092 * size, [(420 * k, 0.16, 0.012), (1900 * k, 0.12, 0.005)], (1500, 8000, 0.17, 0.0025), rng)
    return (down + up) * 0.40 * fade(len(t), 0.0003, 0.05)


# --- air ----------------------------------------------------------------------------


def whoosh(length, low, high, peak=0.6, seed=0, tone=0.0):
    """Something passes the lens. The band climbs until the peak, then falls."""
    t = clock(length)
    rng = np.random.default_rng(300 + seed)
    u = t / length
    shape = np.where(u < peak, (u / peak) ** 2.2, ((1 - u) / (1 - peak)) ** 1.6)
    center = low * (high / low) ** np.where(u < peak, u / peak, 1 - 0.6 * (u - peak) / (1 - peak))
    out = []
    for c in (0, 1):
        n = rng.standard_normal(len(t))
        body = moving_filter(n, center * 1.35, 1.1)
        out.append((body - moving_filter(body, center * 0.55, 0.8)) * shape)
    y = np.column_stack(out) * 0.32
    if tone:
        y += (np.sin(TAU * np.cumsum(center * tone) / RATE) * shape * 0.03)[:, None]
    return y * fade(len(t), 0.004, 0.02)[:, None]


def riser(length, low=280, high=9500, seed=0, tones=()):
    """Tension with a deadline: noise and pitch climb and stop dead."""
    t = clock(length)
    u = t / length
    rng = np.random.default_rng(400 + seed)
    center = low * (high / low) ** (u**1.35)
    y = np.column_stack([moving_filter(rng.standard_normal(len(t)), center, 2.2) - moving_filter(rng.standard_normal(len(t)), center * 0.4, 0.8) * 0.3 for _ in (0, 1)]) * (u**2.4)[:, None] * 0.16
    for k, note_ in enumerate(tones):
        glide = hertz(note_) * 2 ** (u**2.2)
        pulse = 0.62 + 0.38 * signal.sawtooth(TAU * np.cumsum(4 + 12 * u**2) / RATE, 0.15)
        a = (0.25 + 0.5 * k / max(len(tones) - 1, 1)) * np.pi / 2
        y += np.outer(np.sin(TAU * np.cumsum(glide) / RATE) * u**2 * 0.030 * pulse, [np.cos(a), np.sin(a)])
    return y * fade(len(t), 0.01, 0.006)[:, None]


@lru_cache(8)
def impact(low=36.7, length=1.9, seed=0):
    """The floor answers: a falling sine, a soft crack and dust."""
    t = clock(length)
    rng = np.random.default_rng(500 + seed)
    f = low + 62 * np.exp(-t / 0.045)
    y = np.sin(TAU * np.cumsum(f) / RATE) * np.exp(-t / 0.30)
    dust = np.column_stack([band(rng.standard_normal(len(t)), 90, 2600) for _ in (0, 1)]) * (np.exp(-t / 0.11) * 0.34 + np.exp(-t / 0.55) * 0.07)[:, None]
    return (np.tanh(y * 1.3)[:, None] * 0.34 + dust) * fade(len(t), 0.001, 0.4)[:, None]


def swell(x, length):
    """The tail of a sound, backwards, as a way into the next bar."""
    n = int(length * RATE)
    x = np.vstack([x, np.zeros((max(0, n - len(x)), 2))])[:n][::-1]
    return x * (np.linspace(0, 1, n) ** 1.6)[:, None] * fade(n, 0.02, 0.006)[:, None]


# --- the studio ------------------------------------------------------------------------


@lru_cache(4)
def space(length, early, dark, seed):
    """The answer of a room to one clap. High notes fade sooner than low."""
    n = int(length * 1.25 * RATE)
    t = np.arange(n) / RATE
    rng = np.random.default_rng(seed)
    out = np.zeros((n, 2))
    edges = [20, 250, 900, 2600, 6500, 16000]
    for i, (lo, hi) in enumerate(zip(edges, edges[1:])):
        tau = length / 6.9 * (1.12, 1.0, 0.86, 0.60, 0.34)[i] * (1 if i < 3 else dark)
        noise = band(rng.standard_normal((n, 2)), lo, hi)
        out += noise * np.exp(-t / tau)[:, None] * (0.55, 1.0, 0.95, 0.72, 0.42)[i]
    out *= (1 - np.exp(-np.maximum(t - early, 0) / 0.012))[:, None]
    for k in range(9):
        at = int((early * 0.5 + rng.uniform(0, early * 2.2)) * RATE)
        out[at, k % 2] += rng.uniform(0.4, 1.0) * 6 / (1 + k * 0.4)
    return out / np.sqrt((out**2).sum(0).mean())


def reverb(x, length=2.6, early=0.020, dark=1.0, seed=7, low=180):
    ir = space(length, early, dark, seed)
    wet = np.column_stack([signal.fftconvolve(x[:, c], ir[:, c])[: len(x)] for c in (0, 1)])
    return band(wet, low, None, 1)


def duck(times, depth, release, n, hold=0.012):
    """Room for the kick: a gain curve that dips on every beat it plays."""
    env = np.ones(n)
    k = int(0.6 * RATE)
    s = np.arange(k) / RATE
    dip = 1 - (1 - gain(-depth)) * np.where(s < hold, s / hold, np.exp(-(s - hold) / release))
    for t in times:
        a = int(t * RATE)
        if 0 <= a < n:
            b = min(a + k, n)
            env[a:b] = np.minimum(env[a:b], dip[: b - a])
    return env


@njit(cache=True)
def _follow(level, attack, release):
    out = np.empty_like(level)
    y = 0.0
    for i in range(len(level)):
        c = attack if level[i] > y else release
        y = c * y + (1 - c) * level[i]
        out[i] = y
    return out


def compress(x, threshold, ratio, attack=0.012, release=0.16, makeup=0.0):
    """One gain for both channels, so the image never leans."""
    level = np.sqrt((band(x, 90, None, 1) ** 2).mean(1))
    env = _follow(level, np.exp(-1 / (attack * RATE)), np.exp(-1 / (release * RATE)))
    over = np.maximum(20 * np.log10(np.maximum(env, 1e-7)) - threshold, 0)
    return x * gain(makeup - over * (1 - 1 / ratio))[:, None]


@njit(cache=True)
def _hold(need, look, release):
    """The lowest gain needed within the next `look` samples, released slowly."""
    n = len(need)
    out = np.empty_like(need)
    y = 1.0
    for i in range(n):
        low = 1.0
        for k in range(i, min(i + look, n), 4):
            if need[k] < low:
                low = need[k]
        y = low if low < y else release * y + (1 - release) * low
        out[i] = y
    return out


def tilt(x, low, high):
    """Two gentle shelves around 95 Hz and 4.2 kHz, in decibels."""
    return x + (gain(low) - 1) * band(x, None, 95, 1) + (gain(high) - 1) * band(x, 4200, None, 1)


def limit(x, ceiling=-1.0, look=0.004, release=0.09):
    """A true-peak limiter: it measures between the samples as well."""
    fine = np.abs(signal.resample_poly(x, 4, 1, axis=0)).max(1)
    peak = fine[: len(x) * 4].reshape(-1, 4).max(1)
    need = np.minimum(1.0, gain(ceiling) / np.maximum(peak, 1e-9))
    k = int(look * RATE)
    env = _hold(need, k + 1, np.exp(-1 / (release * RATE)))
    # A short average turns steps into ramps and still ends before the peak.
    soft = np.convolve(np.concatenate([np.ones(k), env]), np.ones(k) / k, "valid")[: len(x)]
    return x * np.minimum(soft, need)[:, None]
