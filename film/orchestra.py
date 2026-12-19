"""Acoustic instruments, synthesizers and sound effects at 48 kHz.

All pitches are concert A=440. Independent seeded generators retain the
same finger noise, detuning and stereo room on every print.
"""

from fractions import Fraction
from functools import lru_cache
import math
from pathlib import Path

import numpy as np
from scipy import signal
from scipy.io import wavfile

ROOT = Path(__file__).resolve().parents[1]
CACHE = ROOT / ".cache"
RATE = 48000
SAMPLES = RATE * 60
TAU = math.tau
INSTRUMENTS = ROOT / "assets" / "instruments"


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
            (220, 790, 1.0, 0.33),
            (790, 3180, 0.88, 0.76),
            (3180, 11900, 0.64, 0.67),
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


@lru_cache
def pitches(instrument):
    return sorted(int(f.stem.split("-")[-1]) for f in INSTRUMENTS.glob(f"{instrument}-*.wav"))


@lru_cache(maxsize=120)
def sample(instrument, note):
    """Transpose from the nearest recorded note. A bandlimited rational
    resampler keeps the transients intact when the strings climb an octave.
    Percussion keys select individual takes without changing their pitch.
    """
    key = min(pitches(instrument), key=lambda k: abs(k - note))
    rate, pcm = wavfile.read(INSTRUMENTS / f"{instrument}-{key}.wav")
    ratio = Fraction(RATE / rate * 2 ** ((key - note) / 12)).limit_denominator(512)
    audio = pcm.astype(np.float32) / 32768.0
    if ratio != 1:
        audio = signal.resample_poly(audio, ratio.numerator, ratio.denominator, axis=0)
    return audio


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
        shape = (-1, 1) if y.ndim == 2 else (-1,)
        y[-n:] *= np.linspace(1.0, 0.0, n, dtype=np.float32).reshape(shape)
        y[:20] *= np.linspace(0.0, 1.0, 20, dtype=np.float32).reshape(shape)
        y = y[a:count]
        p, q = pan_gains(pan)
        loc = slice(offset + a, offset + count)
        if y.ndim == 2:
            self.dry[loc, 0] += y[:, 0] * p
            self.dry[loc, 1] += y[:, 1] * q
            self.send[loc] += y.mean(axis=1) * wet
        else:
            self.dry[loc, 0] += y * p
            self.dry[loc, 1] += y * q
            self.send[loc] += y * wet

    def master(self, tail=2.76):
        tracks = filter_band(self.dry + 0.70 * room(self.send, tail, 518), 29, 18500)
        return tracks * ease(timeline(), 59.88, 59.14)[:, None]

    def play(self, at, instrument, note, db, length, pan=0.0, wet=0.23):
        """Place the perceived attack on the beat. A longer bow stroke
        speaks later than a hammer or a damped string. Let the recorded
        stroke lead the beat and release it with a curved envelope.
        """
        advance = {
            "spiccato": 0.107,
            "pluck": 0.032,
            "marimba": 0.014,
            "hands": 0.013 if note == 0 else 0.001,
            "shaker": 0.045 if note == 0 else 0.018,
            "hat": 0.004,
            "zither": 0.007,
            "piano": 0.006,
        }.get(instrument, 0.0)
        x = sample(instrument, note)
        if instrument in ("cello", "violin"):
            # Choose a settled fragment of bow, before the stronger
            # vibrato at the end. Stagger entries and changes of bow.
            middle = max(0, len(x) - round(RATE * (length + 0.10)))
            offset = min(middle, round(RATE * self.rng.uniform(0.92, 1.42)))
            x = x[offset:]
        x = x[: round((length + advance) * RATE)]
        t = timeline(len(x) / RATE)
        d = len(t) / RATE
        release = min(d * 0.4, 0.49)
        if instrument in ("hat", "shaker", "hands"):
            release = min(d * 0.42, 0.071)
        gate = ease(t, d, d - release)
        if instrument in ("cello", "violin"):
            gate *= ease(t, 0, min(0.42, d * 0.28))
        if instrument == "piano":
            gate *= 0.27 + 0.73 * np.exp(-t * 0.83)
        x = x * (gate if x.ndim == 1 else gate[:, None])
        self.add(at - advance, x, db, pan, wet)

    def reverse(self, end, note, db, duration, pan=0.0):
        # A damper lifting before the beat leads into the forward note.
        t = timeline(duration)
        x = sample("piano", note)[: len(t)][::-1]
        ramp = ease(t, 0.0, duration) ** 1.35 * ease(t, duration, duration - 0.027)
        self.add(end - duration, x * ramp[:, None], db, pan, 0.36)

    def keys(self, at, note, db, length, pan=0.0):
        """Two offset oscillators with a fast, velocity-sensitive filter
        decay. The harder the strike, the more harmonics open at the top.
        The two channels share a fundamental throughout the release.
        """
        t = timeline(length)
        f = hz(note)
        tone = np.zeros((len(t), 2), np.float32)
        vel = np.clip((db + 26.0) / 14.0, 0.14, 1.0)
        th = phase(t, f * (1.0 + 0.011 * np.exp(-t * 117)))
        for i, spread in enumerate([1.0021, 0.9979]):
            detuned = th * spread + self.rng.uniform(-0.39, 0.39)
            body = np.sin(th) + 0.68 * np.sin(detuned)
            for h in range(2, min(17, int(15900 / f))):
                edge = np.sin(detuned * h + 0.16 * h) + 0.6 * np.sin(th * h)
                decay = (2.4 + 1.6 * h) * (1.27 - 0.55 * vel)
                body += edge * np.exp(-t * decay) * (1.48 / h ** 1.06)
            tone[:, i] = np.tanh(0.81 * body) + 0.26 * body
        tone += self.air(t, 2250, 11150)[:, None] * (0.17 * np.exp(-t * 151.0))[:, None]
        shape = 0.63 * np.exp(-t * 7.4) + 0.37 * np.exp(-t * 2.19)
        shape *= ease(t, 0.0, 0.0016) * ease(t, length, length - min(0.25, 0.42 * length))
        self.add(at, tone * shape[:, None], db, pan, 0.21)

    def prism(self, at, note, db, length, pan):
        """A close pair of octave saws with a moving resonant edge.
        Building the partials separately keeps the sweep below Nyquist.
        The edges fan out in stereo, leaving the first octave centred.
        """
        t = timeline(length)
        f = hz(note)
        fade = np.exp(-t * 13.7)
        th = phase(t, f * (1 + 0.0092 * np.exp(-t * 86.3)))
        source = np.zeros((len(t), 2), np.float32)
        cutoff = 2.4 + (0.72 * fade + 0.28 * np.exp(-t * 4.3)) * 25
        for side in (0, 1):
            spread = side * 2 - 1
            body = np.sin(th) + 0.38 * np.sin(th * 2 + spread * 0.33)
            for h in range(2, min(34, int(17750 / f))):
                limit = 1 / (1 + (h / cutoff) ** 5)
                edge = np.exp(-(((h - 0.8 * cutoff) / (cutoff * 0.27)) ** 2))
                theta = h * (th * (1 + 0.0027 * spread) + spread * 0.091)
                wave = np.sin(theta + 0.6) + 0.52 * np.sin(th * 1.0007 * h)
                body += wave * (limit + 1.2 * edge) / (h ** 0.81)
            y = np.tanh(1.12 * body)
            source[:, side] = y + 0.17 * body
        gate = (0.45 * fade + 0.55 * np.exp(-t * 3.7))
        gate *= ease(t, 0.0, 0.0023) * ease(t, length, length - min(0.141, length * 0.39))
        self.add(at, source * gate[:, None], db, pan, 0.134)

    def bloom(self, at, note, db, length):
        """A tuned hit under the wide-angle moves. The low mode falls
        into the bass while a pair of bright, stretched modes fans out.
        """
        t = timeline(length)
        f = hz(note)
        drift = 2 ** (0.94 * np.exp(-t * 17.88) - 0.08 * ease(t, 0, length))
        th = phase(t, f * drift)
        hit = np.sin(th) + 0.47 * np.sin(2 * th + 0.71)
        hit *= np.exp(-t * 4.3 / length)
        x = np.zeros((len(t), 2), np.float32)
        for i, offset in enumerate([-0.0031, 0.0024]):
            air = self.air(t, 490, 3071) * 0.12 + self.air(t, 5660, 14000) * 0.051
            shell = sum(np.sin(th * (1 + offset) * n + n * 1.83) / n for n in [4, 8, 12, 16])
            x[:, i] = hit + (shell + air) * np.exp(-t * 8.7 / length)
        self.add(at, x * ease(t, 0, 0.0019)[:, None], db, 0.0, 0.23)

    def pad(self, at, note, db, duration, attack, pan):
        """Spread the upper partials around a stable pitch. Three pairs
        drift independently to keep the centre clear for the bass line.
        """
        t = timeline(duration)
        y = np.zeros((len(t), 2), dtype=np.float32)
        f = hz(note)
        for i, cents in enumerate([-8.6, 7.1, 2.28, -3.1, -0.71, 0.83]):
            drift, offset = self.rng.uniform(0, TAU, 2)
            wobble = 1.0 + 0.00087 * np.sin(2.3 * t + drift)
            th = phase(t, f * 2 ** (cents / 1200) * wobble) + offset
            section = np.sin(th) + 0.35 * np.sin(2 * th) + 0.21 * np.sin(3 * th)
            section += (0.112 * np.sin(4 * th) + 0.067 * np.sin(5 * th)) * (0.8 + 0.2 * wobble)
            y[:, i % 2] += section
            y[:, 1 - i % 2] += 0.21 * section
        gate = ease(t, 0, attack) * ease(t, duration, duration - min(duration * 0.47, 0.86))
        self.add(at, y * gate[:, None], db, pan, 0.38)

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

    def bass(self, at, note, duration, db, slide=0.0):
        """Mono plucked bass with a short pitch bend, a clean sub and
        receding overtones audible even on small speakers.
        """
        t = timeline(duration)
        scoop = slide * np.exp(-t * 19.2) + 0.29 * np.exp(-t * 49.1)
        th = phase(t, hz(note) * 2 ** (scoop / 12.0))
        hit = np.exp(-t * 14.1)
        body = np.sin(th + 0.12 * hit * np.sin(2 * th))
        body += 0.49 * np.sin(2 * th + 0.42) * (0.48 + 0.52 * np.exp(-t * 5.1))
        body += 0.27 * np.sin(3 * th + 0.78) * np.exp(-t * 4.22)
        body += hit * (0.158 * np.sin(5 * th) + 0.095 * np.sin(7 * th))
        y = np.tanh(1.39 * body) * (0.42 + 0.58 * np.exp(-t * 5.7))
        y *= ease(t, 0.0, 0.006) * ease(t, duration, duration - min(duration * 0.43, 0.107))
        self.add(at, y, db, 0.0, 0.0)

    def kick(self, at, db, tail):
        # An exponential pitch ramp connects beater to membrane. A
        # separate low mode decays without a noisy release at the tail.
        t = timeline(0.57)
        th = TAU * (50.0 * t + 1.95 * (1.0 - np.exp(-t / 0.025))
                    + 0.76 * (1.0 - np.exp(-t / 0.0021)))
        head = np.sin(th) + 0.26 * np.sin(1.996 * th - 0.47) * np.exp(-t * 24.0)
        body = np.tanh(1.66 * head) * np.exp(-t / tail)
        attack = self.air(t, 1140, 6800) * np.exp(-t / 0.0049) * 0.29
        skin = np.sin(TAU * 189.0 * t) * np.exp(-t / 0.032) * 0.23
        self.add(at, (body + attack + skin) * ease(t, 0, 0.00068), db, 0.0, 0.018)

    def snap(self, at, db, pan, wide):
        """Short, dry finger contact on the close shots. On wide shots
        the palms form a second attack a few milliseconds behind the rim.
        """
        t = timeline(0.24)
        f = (212 if wide else 371) * self.rng.uniform(0.972, 1.028)
        th = TAU * (f * t + 0.73 * (1.0 - np.exp(-t / 0.006)))
        skin = np.sin(th) * np.exp(-t * 38.0) + 0.59 * np.sin(1.73 * th) * np.exp(-t * 77.0)
        tone = self.air(t, 1240, 7240)
        grain = self.air(t, 4300, 13440)
        burst = sum(np.exp(-abs(t - dt) * rate) for dt, rate in [(0.001, 369), (0.009, 253)])
        y = (0.35 * tone + 0.11 * grain) * (burst + 0.38 * np.exp(-t * 26)) + 0.66 * skin
        self.add(at, np.tanh(1.45 * y), db, pan, 0.13)
        offset = self.rng.uniform(0.003, 0.010)
        self.play(at + offset, "hands", 1, db - (1.4 if wide else 4.3), 0.106, -pan, 0.13)
        if wide:
            self.play(at + 0.002, "hands", 0, db - 2, 0.225, pan * 1.7, 0.25)
        else:
            self.wood(at + 0.003, 81, db - 6.4, -0.24)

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
