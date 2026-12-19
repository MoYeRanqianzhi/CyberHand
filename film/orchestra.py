"""Original instrumental voices and miniature sound effects at 48 kHz.

All pitches are concert A=440. Independent seeded generators retain the
same finger noise, detuning and stereo room on every print.
"""

from pathlib import Path
import math

import numpy as np
from scipy import signal
from scipy.io import wavfile

ROOT = Path(__file__).resolve().parents[1]
CACHE = ROOT / ".cache"
RATE = 48000
SAMPLES = RATE * 60
TAU = math.tau


def timeline(duration=60.0):
    return np.arange(round(RATE * duration), dtype=np.float32) / RATE


def hz(note):
    return 440.0 * 2 ** ((note - 69.0) / 12.0)


def ease(t, a, b):
    u = np.clip((t - a) / (b - a), 0.0, 1.0)
    return u * u * (3.0 - 2.0 * u)


def phase(t, f):
    # Double precision on the integral keeps high harmonics in tune
    # during long slides. Reduce the phase before returning to float.
    if np.isscalar(f):
        return t * (TAU * f)
    return (np.cumsum(f, dtype=np.float64) * (TAU / RATE)).astype(np.float32)


def filter_band(x, lo, hi, order=2):
    if lo and hi:
        sos = signal.butter(order, (lo, hi), btype="bandpass", fs=RATE, output="sos")
    elif hi:
        sos = signal.butter(order, hi, btype="lowpass", fs=RATE, output="sos")
    else:
        sos = signal.butter(order, lo, btype="highpass", fs=RATE, output="sos")
    return signal.sosfilt(sos, x, axis=0).astype(np.float32)


def scale(x):
    return x / max(1.0e-6, float(np.max(abs(x))))


def amp(db):
    return 10.0 ** (db / 20.0)


def pan_gains(pan):
    theta = (pan + 1.0) * math.pi * 0.25
    return np.cos(theta), np.sin(theta)


def room(x, tail, seed):
    """Diffuse stereo decay with individually placed early wall returns.
    Bright air dies first. Lower resonances hang behind the next note.
    """
    rng = np.random.default_rng(seed)
    t = timeline(tail * 1.22)
    stereo = np.zeros((len(x), 2), np.float32)
    for i in range(2):
        white = rng.standard_normal(len(t), dtype=np.float32)
        ir = np.zeros_like(white)
        for lo, hi, k, power in [
            (125, 790, 1.0, 0.63),
            (790, 3180, 0.86, 0.79),
            (3180, 9900, 0.61, 0.44),
        ]:
            band = filter_band(white, lo, hi)
            band *= np.exp(-6.91 * t / (tail * k)) * ease(t, 0.021, 0.083)
            ir += band * (power / np.linalg.norm(band))
        for dt, loudness in [
            (0.013, 0.14),
            (0.021, 0.16),
            (0.031, 0.11),
            (0.038, 0.095),
            (0.046, 0.08),
            (0.061, 0.073),
        ]:
            ir[round(RATE * (dt + rng.uniform(-0.004, 0.004)))] += loudness * rng.choice([-1.0, 1.0])
        ir /= np.linalg.norm(ir)
        stereo[:, i] = signal.oaconvolve(x, ir, mode="full")[: len(x)]
    return stereo


class Stage:
    def __init__(self, seed):
        self.rng = np.random.default_rng(seed)
        self.dry = np.zeros((SAMPLES, 2), np.float32)
        self.send = np.zeros(SAMPLES, np.float32)

    def air(self, t, lo, hi):
        y = filter_band(self.rng.standard_normal(len(t), dtype=np.float32), lo, hi)
        return y / max(0.0001, float(np.std(y)))

    def add(self, start, x, db, pan=0.0, wet=0.25):
        offset = round(RATE * start)
        count = min(len(x), len(self.dry) - offset)
        a = max(0, -offset)
        if a >= count:
            return
        # A short taper suppresses discontinuities at the end of a note.
        y = scale(x) * amp(db)
        n = min(len(y) // 3, round(RATE * 0.026))
        y[-n:] *= np.linspace(1.0, 0.0, n, dtype=np.float32)
        y[:20] *= np.linspace(0.0, 1.0, 20, dtype=np.float32)
        y = y[a:count]
        p, q = pan_gains(pan)
        loc = slice(offset + a, offset + count)
        self.dry[loc, 0] += y * p
        self.dry[loc, 1] += y * q
        self.send[loc] += y * wet

    def master(self, tail=2.76):
        tracks = filter_band(self.dry + room(self.send, tail, 518), 29, 18500)
        return tracks * ease(timeline(), 59.88, 59.14)[:, None]

    def pluck(self, start, note, db=-15, length=2.45, pan=0.0, bend=0.0, damped=False):
        """A plucked wire has stretched upper partials and a short nail
        transient. Pitch bends are in semitones, played after the attack.
        """
        rng = self.rng
        t = timeline(length)
        f = hz(note)
        glide = bend * ease(t, 0.087, 0.335) * ease(t, 0.934, 0.67)
        shake = 0.054 * np.sin(t * (TAU * 5.31) + rng.uniform(0, 6.2)) * ease(t, 0.181, 0.52)
        freq = f * 2 ** ((glide + shake + 0.078 * np.exp(-t / 0.039)) / 12.0)
        theta = phase(t, freq)
        point = rng.uniform(0.137, 0.237)
        B = rng.uniform(1.7e-5, 6.2e-5)
        y = np.zeros_like(t)
        for h in range(1, min(31, int(13500.0 / f))):
            # The bridge rejects harmonics with a node at the pluck.
            a = math.sin(math.pi * h * point) / h**1.24
            body = 0.79 + 0.18 * math.cos(0.013 * h * f) + 0.092 * math.sin(0.031 * h * f)
            tau = (0.94 if not damped else 0.19) * (220 / f) ** 0.19 / (0.87 + 0.101 * h**1.29)
            strength = a * body * math.exp(-h * f / (2950.0 if damped else 12800.0))
            sound = theta * (h * math.sqrt(1.0 + B * h * h))
            y += strength * np.sin(sound + rng.uniform(-0.29, 0.29)) * np.exp(-t / tau)
        # Sympathetic return from the body and the adjacent string.
        y += 0.11 * np.sin(theta * 1.0024) * np.exp(-t / 0.89) * ease(t, 0.01, 0.15)
        y *= ease(t, 0.0, 0.0038 if damped else 0.0018)
        y += 0.032 * self.air(t, 640, 6400) * np.exp(-t / 0.008)
        y += 0.024 * self.air(t, 160, 870) * np.exp(-t / 0.027)
        self.add(start, y, db, pan, 0.245 if damped else 0.33)

    def bell(self, start, note, db=-24, pan=0.0, length=2.83):
        t = timeline(length)
        f = hz(note)
        y = np.zeros_like(t)
        for k, g, d in [
            (1.0, 1.0, 1.1),
            (2.006, 0.29, 0.67),
            (2.994, 0.22, 0.492),
            (4.154, 0.051, 0.27),
            (5.49, 0.045, 0.224),
            (6.927, 0.021, 0.17),
        ]:
            if f * k < 16300:
                y += g * np.exp(-t / d) * np.sin(phase(t, k * f) + 0.23)
        y += 0.18 * np.sin(phase(t, f + 1.37)) * np.exp(-t / 1.54)
        self.add(start, y * ease(t, 0.0, 0.0052), db, pan, 0.45)

    def bamboo(self, start, note, duration, db, pan=0.1, scoop=-0.84, slide=0.0):
        """Breath against a flute edge enters ahead of the speaking pitch.
        Vibrato and turbulence grow as the air column establishes itself.
        """
        t = timeline(duration)
        f = hz(note)
        vibrato = ease(t, 0.144, 0.48) * np.sin(31.0 * t + 0.18 * np.sin(9.4 * t))
        jitter = self.air(t, 2.0, 17.0)
        melodic = scoop * np.exp(-t / 0.053) + 0.117 * vibrato + 0.016 * jitter
        melodic += slide * ease(t, duration * 0.72, duration * 0.96)
        th = phase(t, f * 2 ** (melodic / 12.0))
        y = np.sin(th) + 0.245 * np.sin(2 * th + 0.39) + 0.104 * np.sin(3 * th - 0.31)
        y += 0.054 * np.sin(4 * th + 0.43) + 0.035 * np.sin(5 * th)
        turbulence = 0.052 * self.air(t, f * 0.92, f * 3.03) + 0.024 * self.air(t, 2640, 7200)
        flutter = 1.0 + 0.014 * jitter + 0.082 * vibrato
        tail = ease(t, duration, duration - min(0.23, duration * 0.38))
        y = y * ease(t, 0.005, min(duration * 0.35, 0.123)) * tail * flutter
        y += turbulence * ease(t, 0.0, 0.027) * tail * (1.76 - 0.85 * ease(t, 0.06, 0.24))
        self.add(start, y, db, pan, 0.43)

    def bow(self, start, note, duration, db, pan=0.0, bloom=0.49, brightness=1.0):
        """A small desk of bowed strings, independently tuned, bowed and
        panned. Dark lower voices support the score without masking speech.
        """
        t = timeline(duration)
        f = hz(note)
        for j, cents in enumerate([-6.0, 0.5, 5.45]):
            ampmod = self.rng.uniform(0.7, 1.24)
            drift = self.rng.uniform(0, TAU)
            f0 = f * 2 ** (cents / 1200.0)
            vibrato = (
                0.00172 * np.sin(t * (TAU * self.rng.uniform(4.9, 5.9)) + drift) * ease(t, 0.13, 0.88)
            )
            vibrato += 0.0012 * np.sin(drift + 4.6 * t)
            th = phase(t, f0 * (1.0 + vibrato))
            attack = min(duration * 0.39, bloom * self.rng.uniform(0.76, 1.2))
            end = min(duration * 0.42, 1.01)
            gate = ease(t, 0.0, attack) * ease(t, duration, duration - end)
            gate *= 0.89 + 0.11 * np.sin(t * 2.8 + drift)
            y = np.zeros_like(t)
            for h in range(1, 11):
                amp_h = math.exp(-f * h / (brightness * 1880.0)) / (h**1.24)
                y += amp_h * np.sin(th * h + self.rng.uniform(0, TAU))
            y += self.air(t, 890.0, 4900.0) * 0.0101
            side = np.clip(pan + [-0.32, 0.07, 0.33][j], -0.97, 0.97)
            self.add(start + 0.018 * j, y * gate, db - 6.0 + ampmod, side, 0.36)

    def bass(self, start, note, duration, db, gate=0.048):
        t = timeline(duration)
        th = phase(t, hz(note))
        y = np.sin(th) + 0.318 * np.sin(th * 2.0) + 0.15 * np.sin(th * 3.0) + 0.055 * np.sin(th * 4.0)
        y *= ease(t, 0, gate) * ease(t, duration, duration - min(duration * 0.38, 0.41))
        y *= 0.52 + 0.48 * np.exp(-t / 0.44)
        self.add(start, y, db, 0.0, 0.044)

    def drum(self, start, note=35, db=-14, pan=0.0, duration=1.52):
        # A large skin loses tension after the stick releases it. Ringing
        # upper modes and a wooden attack keep the drum audible on phones.
        t = timeline(duration)
        f = hz(note)
        theta = TAU * f * (t + 0.0087 * (1.0 - np.exp(-t / 0.011)) + 0.022 * (1.0 - np.exp(-t / 0.146)))
        y = np.sin(theta) * np.exp(-t / 0.328)
        for h, v, tau in [
            (1.515, 0.64, 0.216),
            (2.117, 0.42, 0.182),
            (2.387, 0.24, 0.183),
            (3.49, 0.25, 0.146),
            (5.11, 0.13, 0.086),
        ]:
            y += v * np.sin(theta * h) * np.exp(-t / tau)
        y += 0.18 * self.air(t, 145.0, 960.0) * np.exp(-t / 0.045)
        y += 0.14 * self.air(t, 1200.0, 5860.0) * np.exp(-t / 0.012)
        self.add(start, np.tanh(0.83 * y) * ease(t, 0.0, 0.0016), db, pan, 0.21)

    def wood(self, start, note=72, db=-25, pan=0.0):
        t = timeline(0.27)
        f = hz(note)
        y = np.sin(phase(t, f)) + 0.36 * np.sin(phase(t, 2.47 * f))
        y = y * np.exp(-t / 0.033) + self.air(t, 471, 6200) * 0.41 * np.exp(-t / 0.008)
        self.add(start, y, db, pan, 0.23)

    def sweep(self, at, length, db, pan=0.0, rise=True):
        t = timeline(length)
        x = t / length
        u = x if rise else 1.0 - x
        # A large camera move displaces a lower band of air than a small
        # flick of a tool. Let the air tail spill past the beat.
        rate = np.clip(0.84 / length, 0.56, 1.62)
        curve = u ** (1.82 + rate) * ease(u, 1.0, 0.935)
        y = self.air(t, 115 * rate, 341 * rate) * 0.81
        y += self.air(t, 581 * rate, 2230 * rate) * 0.37 * u
        y += self.air(t, 3980, 10900) * 0.13 * u * u
        y += 0.54 * np.sin(phase(t, 76 * rate * 2.0 ** (1.03 * u)))
        self.add(at - length if rise else at, y * curve, db - 2.9, pan, 0.42)


def write(name, data):
    wavfile.write(CACHE / f"{name}.wav", RATE, np.asarray(data, np.float32))
    peak = 20.0 * np.log10(np.max(abs(data)))
    print(f"{name:<12} peak {peak:6.2f} dBFS", flush=True)
