"""The music, 120 beats a minute in D, and every sound the picture makes.

    python film/score.py zh        writes .cache/audio/zh.wav

One idea holds it together: a hand has five fingers, so the theme has five
notes. When light splits into ten hands the theme becomes ten notes, and
once the ten are at work each click on screen plays its owner's note. The
melody of that scene is whatever the picture is doing.

Times inside a shot are given in frames, times in the music in bars.
"""

from pathlib import Path
import sys

import numpy as np
import soundfile as sf

import band
from band import RATE, Bus, gain
import ease
import plan
from prep import craft, crew, tour
from prep.ask import SPEECH

ROOT = Path(__file__).resolve().parents[1]
LENGTH = plan.TOTAL / plan.FPS

HAND = [69, 71, 74, 76, 78]
TEN = [57, 59, 62, 64, 66, 69, 71, 74, 76, 78]

# Bass note and upper voices. Neighbors share tones, so chords melt.
D9 = 38, (57, 62, 64, 66)
A_C = 37, (57, 61, 64, 69)
B7 = 35, (57, 62, 66, 69)
G9 = 31, (57, 59, 62, 66)
D_F = 30, (57, 62, 64, 69)
E9 = 28, (55, 59, 62, 66)
SUS = 33, (57, 62, 64, 69)
A = 33, (57, 61, 64, 69)


def deep(chord):
    """The root of a chord in the octave that is felt rather than heard."""
    f = band.hertz(chord[0])
    return f / 2 if f > 62 else f


def bar(n, beat=0.0):
    return n * 2.0 + beat * 0.5


def at(shot, frame):
    return (plan.SHOTS[shot][0] + frame) / plan.FPS


# The arc of the film in decibels: (bar, level). Early scenes hold back, so
# that ten hands at work are louder than anything before them.
RIDE = [(0, 1.5), (2.9, 1.5), (3, 0), (3.95, -0.5), (4, -3.2), (7.9, -2.6), (8, -2.2), (11.95, -1.6), (12, -1.0), (15.95, -0.8), (16, -1.0), (17.9, 0.0), (18, -1.6),
        (21.9, -1.0), (22, -1.4), (22.9, -2.6), (23.86, -1.4), (24, 2.6), (28.2, 2.6), (28.3, -0.5), (30.6, 0.5), (31, 2.0), (32.9, 1.6), (33, -0.8), (35.9, 0.0), (36, 0.2), (37.9, 0.6), (38, 0.6), (42.5, 0.0)]


class Score:
    def __init__(self, lang):
        self.lang = lang
        self.bus = {name: Bus(LENGTH + 2, seed) for seed, name in enumerate(("drums", "bass", "keys", "strings", "pads", "foley", "air"), 1)}
        self.kicks = []
        self.rng = np.random.default_rng(11)

    # --- short names for players ------------------------------------------------

    def glass(self, t, pitch, db=-14, pan=0.0, length=1.6, hard=0.5, hall=0.34):
        self.bus["keys"].add(t, band.glass(pitch, length, hard), db, pan, hall=hall)

    def play(self, t, name, pitch, db=-14, length=1.0, pan=0.0, hall=0.16, room=0.0, release=0.14):
        lead = 0.0 if name in ("violin", "cello") else band.LEAD
        bus = "strings" if name in ("violin", "cello", "spiccato", "pluck") else "keys"
        self.bus[bus].add(t - lead, band.note(name, pitch, length + lead, release), db, pan, hall=hall, room=room)

    def pad(self, t, chord, length, db=-20, bright=0.4, attack=0.35, release=0.9, low=False):
        root, upper = chord
        for pitch in upper:
            self.bus["pads"].add(t, band.pad(pitch, length, bright, attack, release), db, 0, hall=0.22)
        if low:
            self.bus["pads"].add(t, band.pad(root + 12, length, bright * 0.5, attack, release), db - 1, 0)

    def low(self, t, pitch, length, db=-9, bite=0.45):
        self.bus["bass"].add(t, band.bass(pitch, length, bite), db)

    def kick(self, t, db=-5):
        self.bus["drums"].add(t, band.kick(), db)
        self.kicks.append(t)

    def snap(self, t, db=-13):
        self.bus["drums"].add(t, band.snap(int(self.rng.integers(2))), db, 0, room=0.30, hall=0.05)

    def hat(self, t, db=-22, open_=False, pan=0.22):
        kind = 2 if open_ else int(self.rng.integers(2))
        x = band.takes("hat")[kind]
        x = band.band(x, 5200, None)[: int(RATE * (0.24 if open_ else 0.06))]
        self.bus["drums"].add(t, x * band.fade(len(x), 0.0003, 0.05 if open_ else 0.03)[:, None], db + self.rng.uniform(-1.2, 1.2), pan)

    def shaker(self, t, db=-24, side=0):
        self.bus["drums"].add(t, band.takes("shaker")[side], db + self.rng.uniform(-1.5, 1.0), -0.30)

    def click(self, t, db=-13, pan=0.0, weight=0.5, room=0.10):
        self.bus["foley"].add(t, band.click(int(self.rng.integers(12)), weight), db, pan, room=room)

    def key(self, t, db=-10, pan=0.0, size=1.0, room=0.14, hall=0.0):
        self.bus["foley"].add(t, band.key(int(self.rng.integers(12)), size), db, pan, room=room, hall=hall)

    def rush(self, first, last, low, high, db=-16, peak=0.62, pan=(0, 0), tone=0.0, hall=0.12):
        x = band.whoosh(last - first, low, high, peak, int(self.rng.integers(99)), tone)
        a = (np.linspace(pan[0], pan[1], len(x)) + 1) * np.pi / 4
        self.bus["air"].add(first, x * np.sqrt(2) * np.column_stack([np.cos(a), np.sin(a)]), db, 0, hall=hall)

    def rise(self, first, last, db=-12, tones=(), low=280, high=9500):
        self.bus["air"].add(first, band.riser(last - first, low, high, int(self.rng.integers(99)), tuple(tones)), db, 0, hall=0.10)

    def boom(self, t, db=-8, low=36.7, hall=0.22):
        self.bus["air"].add(t, band.impact(low), db, 0, hall=hall)

    def back(self, t, pitches, length=1.0, db=-16):
        """A glass chord played backwards that ends exactly at `t`."""
        n = int(length * RATE) + RATE
        x = np.zeros((n, 2))
        for i, p in enumerate(pitches):
            g = band.glass(p, 2.2, 0.3)
            m = min(n, len(g))
            x[:m] += np.outer(g[:m], [1 - 0.3 * (i % 2), 0.7 + 0.3 * (i % 2)])
        wet = band.reverb(x, 1.8)
        self.bus["air"].add(t - length, band.swell(x * 0.4 + wet * 1.6, length), db, 0, hall=0.1)

    # --- patterns -----------------------------------------------------------------

    def groove(self, n, chord, power=0.0, feet=(0, 6, 10), hands=(4, 12), hats=(2, 6, 10, 14), shake=True, line=None, bite=0.45, steps=range(16)):
        """One bar of drums and bass in sixteenths."""
        t = lambda k: bar(n) + k * 0.125 + (0.006 if k % 2 else 0)
        for k in feet:
            if k in steps:
                self.kick(t(k), -5.5 + power - (0 if k in (0, 8) else 2.0))
        for k in hands:
            if k in steps:
                self.snap(t(k) + 0.004, -11.5 + power)
        for k in hats:
            if k in steps:
                self.hat(t(k), -18.5 + power, open_=k == 14)
        if shake:
            for k in steps:
                self.shaker(t(k), (-25, -29, -23, -28)[k % 4] + power, k % 2)
        for k, shift, size in line if line is not None else ((0, 0, 4.6), (6, 0, 1.6), (10, 0, 2.4), (13, 12, 1.0)):
            if k in steps:
                self.low(t(k), chord[0] + shift, size * 0.125, -9.5 + power * 0.6 - (0 if k == 0 else 1.5), bite)

    def mallets(self, n, chord, db=-20, steps=(0, 3, 6, 8, 11, 14), octave=12, beats=range(16)):
        """The tresillo that runs under most of the film, on wood."""
        voices = chord[1]
        for i, k in enumerate(steps):
            if k in beats:
                self.play(bar(n) + k * 0.125, "marimba", voices[(i * 3 + n) % 4] + octave, db - (0 if k in (0, 8) else 2.5) + self.rng.uniform(-1, 1), 0.5, -0.34 + 0.68 * (i % 2), 0.14)

    def stab(self, t, chord, db=-13, length=0.7, notes=("piano", "pluck")):
        for i, pitch in enumerate(chord[1]):
            for name in notes:
                self.play(t + 0.006 * i, name, pitch, db - 1.2 * i - (3 if name == "pluck" else 0), length, (-0.4, 0.25, -0.15, 0.45)[i], 0.24)
        self.play(t, "piano", chord[0] + 12, db - 1, length + 0.3, 0, 0.14)

    # --- the film --------------------------------------------------------------------

    def page(self):
        S = "page"
        # Almost nothing. Whoever is watching should lean in.
        self.pad(0.25, (38, (50, 57)), 5.4, -27, 0.12, attack=1.8, release=1.2)
        for f, pitch, db in ((0, 81, -20), (60, 78, -21), (90, 76, -23), (120, 74, -20), (180, 69, -24)):
            self.glass(at(S, f) + 0.02, pitch, db, 0.3 - 0.1 * (f % 90 == 0), 2.4, 0.35, 0.7)
        for f, pitch in ((0, 62), (120, 59), (240, 55)):
            self.play(at(S, f) + 0.03, "piano", pitch, -22, 2.6, -0.1, 0.4)
        self.rush(at(S, 50), at(S, 150), 700, 2600, -34, 0.5, (-0.6, 0.6))
        # Press, drag across two words, let go.
        self.click(at(S, 203), -14, -0.35)
        self.rush(at(S, 204), at(S, 242), 1800, 4200, -36, 0.7, (-0.4, 0.0))
        self.click(at(S, 240), -20, 0.0)
        self.key(at(S, 270), -8, -0.08, 0.95)
        self.play(at(S, 270), "piano", 69, -17, 1.1, -0.1, 0.42)
        self.key(at(S, 285), -8, 0.05, 1.0)
        self.play(at(S, 285), "piano", 76, -16, 1.6, 0.1, 0.42)
        self.rush(at(S, 296), at(S, 344), 500, 1600, -33, 0.5, (-0.1, 0.2))
        self.back(at(S, 360), (62, 69, 74, 78), 1.15, -17)
        # The click that starts everything: light runs through the arrow.
        self.click(at(S, 360), -7, 0.05, 1.0, 0.3)
        self.boom(at(S, 360), -13, 36.7)
        for i, pitch in enumerate(HAND):
            self.glass(at(S, 360 + 7.5 * i), pitch + 12, -13 + 0.8 * i, -0.4 + 0.2 * i, 2.6, 0.6, 0.6)
            self.play(at(S, 360 + 7.5 * i), "piano", pitch, -15 + 0.6 * i, 1.6, -0.2 + 0.1 * i, 0.3)
        self.pad(at(S, 360), D9, 1.7, -17, 0.7, attack=0.5, release=0.5)
        self.low(at(S, 360), 38, 1.8, -10, 0.2)
        self.rise(bar(3, 1.5), bar(4), -16, (62, 69))

    def macro(self):
        S = "macro"
        chords = [G9, A, B7, D_F]
        for i, chord in enumerate(chords):
            t = at(S, 60 * i)
            self.boom(t, -13 + i, deep(chord))
            self.stab(t, chord, -13)
            self.pad(t, chord, 0.92, -18, 0.55, attack=0.03, release=0.25)
            self.low(t, chord[0], 0.42, -8.5)
            self.low(t + 0.75, chord[0] + 12, 0.16, -13)
            self.kick(t, -5.5)
            self.kick(t + 0.625, -10)
            self.snap(t + 0.5, -16 + i)
            self.back(t + 1.0, [p + 12 for p in chord[1][1:]], 0.42, -21)
            for k in range(8):
                self.play(t + k * 0.125, "marimba", chord[1][(k * 3) % 4] + 12, -24 + 3 * (k % 4 == 0) + i, 0.4, 0.5 * (-1) ** k, 0.2)
                if i > 1:
                    self.shaker(t + k * 0.125, -27, k % 2)
        # Light on an edge, whenever it catches.
        for f, pitch in ((10, 90), (24, 86), (47, 93), (71, 88), (96, 90), (113, 95), (134, 93), (158, 90), (187, 98), (204, 93), (224, 95), (233, 97)):
            self.glass(at(S, f), pitch, -25, self.rng.uniform(-0.8, 0.8), 1.8, 0.8, 0.9)

    def title(self):
        S = "title"
        self.stab(bar(6), G9, -12)
        self.boom(bar(6), -11, deep(G9))
        # The theme, one finger at a time, as the name appears.
        for beat, pitch, size in zip((0, 0.5, 1.0, 1.5, 2.0), HAND, (0.6, 0.6, 0.6, 0.6, 2.4)):
            t = bar(6, beat)
            self.play(t, "piano", pitch, -10, size, 0.05, 0.3)
            self.play(t, "piano", pitch + 12, -16, size, 0.15, 0.4)
            self.glass(t, pitch + 12, -14, 0.1, 2.0, 0.5, 0.5)
            self.play(t, "pluck", pitch - 12, -17, 0.5, -0.2, 0.2)
        self.play(bar(6), "violin", 71, -21, 1.0, 0.35, 0.4, release=0.35)
        self.play(bar(6, 2), "violin", 73, -19, 0.95, 0.35, 0.4, release=0.35)
        self.play(bar(6), "cello", 55, -19, 0.95, -0.3, 0.3, release=0.3)
        self.play(bar(6, 2), "cello", 57, -18, 0.95, -0.3, 0.3, release=0.3)
        self.pad(bar(6), G9, 1.0, -17, 0.5, attack=0.05, release=0.3)
        self.pad(bar(6, 2), A, 1.0, -16, 0.6, attack=0.08, release=0.3)
        for n, chord, feet in ((6, G9, (0, 6)), (6, A, (8, 13))):
            for k in feet:
                self.kick(bar(6) + k * 0.125, -6 - (k % 8 > 0) * 2.5)
            self.low(bar(6) + feet[0] * 0.125, chord[0], 0.8, -9)
        self.snap(bar(6, 1), -15), self.snap(bar(6, 3), -14)
        self.rise(bar(6, 2.5), bar(7), -17)
        self.click(at(S, 104), -15, 0.4)
        # The promise. Home chord, everything open.
        self.boom(bar(7), -8.5, 36.7)
        self.kick(bar(7), -4.5)
        self.stab(bar(7), D9, -10, 1.6)
        self.pad(bar(7), D9, 1.7, -14, 0.75, attack=0.03, release=0.6)
        self.low(bar(7), 38, 1.75, -8, 0.3)
        self.play(bar(7), "violin", 74, -18, 1.7, 0.35, 0.45, release=0.4)
        self.play(bar(7), "violin", 81, -21, 1.7, 0.5, 0.5, release=0.4)
        self.play(bar(7), "cello", 50, -16, 1.7, -0.3, 0.3, release=0.4)
        for beat, pitch in ((0, 90), (0.5, 86), (1, 81), (1.75, 78), (2.5, 74), (3, 76)):
            self.glass(bar(7, beat), pitch, -17, 0.35 * (-1) ** int(beat * 2), 2.2, 0.5, 0.6)
        self.snap(bar(7, 1), -15), self.snap(bar(7, 3), -14)
        self.kick(bar(7, 2.5), -8)

    def see(self):
        S = "see"
        chords = [B7, G9, D_F, SUS]
        for i, chord in enumerate(chords):
            n = 8 + i
            quiet = i == 2 or i == 3
            self.groove(n, chord, 0.0 if not quiet else -1.5, hands=(4, 12) if not quiet else (12,), hats=(2, 6, 10, 14), line=None if not quiet else ((0, 0, 6), (10, 0, 3)))
            self.mallets(n, chord, -20 if not quiet else -25)
            self.pad(bar(n), chord if i < 3 else SUS, 1.9, -20, 0.45, attack=0.08, release=0.3)
        self.stab(bar(8), B7, -14)
        # The sweep. A glissando as wide as the screen, 0.6 seconds long.
        self.rush(at(S, 18), at(S, 78), 500, 7200, -13, 0.62, (-0.9, 0.9), 0.5)
        scale = [62, 64, 66, 69, 71]
        for k in range(20):
            self.glass(at(S, 30 + 36 * k / 19), scale[k % 5] + 12 * (k // 5) + 12 - 12 * (k > 14), -23 + 0.25 * k, -0.9 + 1.8 * k / 19, 1.0, 0.7, 0.5)
        self.glass(at(S, 67), 86, -14, 0.5, 2.4, 0.6, 0.7)
        # The interface lets go of its frame.
        self.rush(at(S, 190), at(S, 262), 160, 1900, -18, 0.7, (0, 0))
        self.back(at(S, 252), (62, 69, 74), 0.8, -20)
        # Nine controls, nine names, nine steps up.
        for i, (_, f) in enumerate(tour.visits().items()):
            pitch = [62, 64, 66, 69, 71, 74, 76, 78, 81][i]
            pan = -0.5 + i / 8
            self.click(at(S, f + 2), -18, pan)
            self.glass(at(S, f + 3), pitch + 12, -13 + 0.3 * i, pan, 1.8, 0.55, 0.45)
            self.play(at(S, f + 3), "marimba", pitch, -12 + 0.3 * i, 0.8, pan, 0.25)
            self.play(at(S, f + 3), "pluck", pitch - 12, -19 + 0.4 * i, 0.5, -pan, 0.2)
        self.play(bar(10), "violin", 69, -24, 1.9, 0.4, 0.4, release=0.4)
        self.play(bar(11), "violin", 76, -21, 1.9, 0.4, 0.4, release=0.3)
        self.play(bar(11), "cello", 57, -20, 1.9, -0.3, 0.3, release=0.3)
        self.rush(at(S, 424), at(S, 484), 240, 2600, -15, 0.80, (0.2, 0))
        self.rise(bar(11, 2), bar(12), -16)

    def verbs(self):
        # Click. The bar holds its breath for one beat, then the word lands.
        t = at("click", 30)
        self.pad(bar(12), D9, 0.42, -26, 0.2, attack=0.02, release=0.06)
        self.shaker(bar(12, 0.5), -26, 0)
        self.click(t, -3.5, 0.10, 1.0, 0.22)
        self.key(t, -9, 0.05, 1.7, 0.2)
        self.boom(t, -7, 36.7)
        self.stab(t, D9, -10, 1.0)
        self.pad(t, D9, 1.3, -16, 0.7, attack=0.01, release=0.15)
        self.groove(12, D9, 0.5, feet=(4, 10), hands=(12,), line=((4, 0, 4), (10, 0, 2), (13, 12, 1)), steps=range(4, 16))
        self.mallets(12, D9, -19, beats=range(6, 16))
        # Drag. Something heavy slides along the floor and stops on two.
        S = "drag"
        self.groove(13, A_C, 0.0, feet=(0, 8, 14), hands=(4, 12))
        self.mallets(13, A_C, -21)
        self.pad(bar(13), A_C, 1.85, -19, 0.45, attack=0.03, release=0.2)
        self.click(at(S, 14), -11, -0.5)
        self.rush(at(S, 15), at(S, 64), 220, 1500, -13, 0.72, (-0.6, 0.35), 0.35)
        for k, pitch in enumerate((61, 64, 69, 73, 76)):
            self.glass(at(S, 24 + 7.5 * k), pitch, -22 + 1.5 * k, -0.6 + 0.24 * k, 1.0, 0.6, 0.3)
        self.key(at(S, 60), -7, 0.3, 1.5, 0.25)
        self.click(at(S, 61), -13, 0.3)
        self.stab(at(S, 60), A_C, -12, 0.8)
        # Type. The keys play the bar.
        S = "type"
        self.groove(14, B7, 0.0, feet=(0, 8), hands=(12,), hats=(6, 14), shake=False)
        self.pad(bar(14), B7, 1.85, -19, 0.45, attack=0.03, release=0.2)
        keys = {"zh": ((15, 62), (22, 66), (30, 69), (45, 71), (60, 74)), "en": ((15, 62), (22, 66), (30, 69), (37, 71), (52, 74))}[self.lang]
        for i, (f, pitch) in enumerate(keys):
            self.key(at(S, f), -4.5, -0.35 + 0.17 * i, 1.6 if self.lang == "zh" and i == 3 else 1.0, 0.2)
            self.play(at(S, f), "marimba", pitch, -11, 0.7, -0.35 + 0.17 * i, 0.25)
            self.glass(at(S, f), pitch + 12, -18, -0.35 + 0.17 * i, 1.2, 0.5, 0.35)
        self.stab(at(S, 60), B7, -13, 0.9)
        self.mallets(14, B7, -21, beats=range(10, 16))
        # Draw. One line, one breath, one dot.
        S = "draw"
        self.groove(15, G9, 0.0, feet=(0, 6, 10), hands=(4, 12))
        self.pad(bar(15), G9, 1.85, -18, 0.55, attack=0.03, release=0.15)
        self.play(at(S, 5), "violin", 78, -18, 1.25, 0.15, 0.4, release=0.25)
        self.play(at(S, 5), "violin", 74, -20, 1.25, 0.35, 0.4, release=0.25)
        t = band.clock(1.35)
        pen = np.random.default_rng(3).standard_normal(len(t))
        strokes = 0.35 + 0.65 * np.abs(np.sin(np.pi * t / (1.35 / 7)))
        self.bus["foley"].add(at(S, 5), band.band(pen, 2600, 7800) * strokes * band.fade(len(t), 0.02, 0.05) * 0.10, -13, -0.1, room=0.1)
        for k, pitch in enumerate((66, 69, 71, 74, 78, 81)):
            self.glass(at(S, 8 + 13 * k), pitch, -20 + 0.8 * k, -0.4 + 0.16 * k, 1.4, 0.5, 0.4)
        self.click(at(S, 90), -9, 0.25)
        self.glass(at(S, 90), 86, -10, 0.25, 2.6, 0.7, 0.6)
        self.play(at(S, 90), "pluck", 62, -11, 0.8, 0.1, 0.25)
        self.rush(at(S, 94), at(S, 124), 300, 3200, -14, 0.85)

    def paint(self):
        S = "paint"
        for i, chord in enumerate((E9, SUS)):
            n = 16 + i
            self.groove(n, chord, -0.5 + 0.8 * i, feet=(0, 4, 8, 12) if i == 0 else (0, 4, 8), hands=(4, 12) if i == 0 else (4,), steps=range(16) if i == 0 else range(10), line=((0, 0, 3.4), (4, 12, 1.4), (6, 0, 1.6), (8, 0, 3.4), (12, 12, 1.4), (14, 7, 1.5)))
            self.pad(bar(n), chord, 1.9 if i == 0 else 1.0, -18 + i, 0.5 + 0.2 * i, attack=0.05, release=0.3)
        self.stab(bar(16), E9, -13)
        # Short bows carry the brush from layer to layer.
        run = [64, 67, 71, 74, 71, 67, 71, 74, 76, 74, 71, 74, 79, 76, 74, 71, 69, 74, 76, 81]
        for k, pitch in enumerate(run):
            self.play(bar(16) + k * 0.125, "spiccato", pitch - 12, -17 + 0.22 * k - 2 * (k % 2), 0.22, -0.3 + 0.6 * (k % 2), 0.22)
        for f, pitch, size in ((0, 71, 0.95), (60, 74, 0.95), (120, 76, 0.45), (150, 81, 1.5)):
            self.play(at(S, f), "violin", pitch, -16 + f / 60, size, 0.3, 0.42, release=0.3)
            self.play(at(S, f), "violin", pitch - 12, -18 + f / 60, size, -0.1, 0.4, release=0.3)
        for k in range(10):
            self.rush(at(S, 6 + 15 * k), at(S, 24 + 15 * k), 900, 3400, -30, 0.45, (-0.7 * (-1) ** k, 0.7 * (-1) ** k))
        self.boom(at(S, 150), -12, 36.7)
        self.stab(at(S, 150), A, -11, 1.5)
        self.pad(at(S, 150), A, 1.2, -16, 0.7, attack=0.02, release=0.6)
        for k, pitch in enumerate((81, 85, 88)):
            self.glass(at(S, 150 + 6 * k), pitch, -15, -0.2 + 0.25 * k, 2.6, 0.5, 0.7)

    def ask(self):
        S = "ask"
        # Drums leave. Two keys, and a room lights up around them.
        self.key(at(S, 24), -3.5, -0.25, 1.5, 0.3, 0.12)
        self.key(at(S, 30), -2.5, 0.25, 1.15, 0.3, 0.16)
        self.boom(at(S, 30), -9, deep(G9))
        self.back(at(S, 36), (66, 69, 74), 0.22, -20)
        for n, chord in ((18, G9), (19, D_F), (20, E9), (21, SUS)):
            first = at(S, 30) if n == 18 else bar(n)
            self.pad(first, chord, bar(n + 1) - first, -14.5, 0.55, attack=0.5 if n == 18 else 0.25, release=0.55)
            self.low(first, chord[0] + (12 if chord[0] < 30 else 0), bar(n + 1) - first - 0.05, -11, 0.05)
            for i, pitch in enumerate(chord[1]):
                self.play(first + 0.04 * i, "piano", pitch, -19 - i, 2.4, -0.3 + 0.2 * i, 0.5)
            self.play(first, "violin", chord[1][3] + 12, -24, bar(n + 1) - first, 0.4, 0.55, release=0.5)
            self.play(first, "cello", chord[1][0] - 12, -20, bar(n + 1) - first, -0.35, 0.4, release=0.5)
        # The drop falls upward and opens.
        t = band.clock(0.5)
        slide = np.sin(band.TAU * np.cumsum(band.hertz(62) * 2 ** (1.0 * ease.smooth(np.minimum(t / 0.30, 1)))) / RATE) * np.exp(-t / 0.16)
        self.bus["keys"].add(at(S, 36), slide * band.fade(len(t), 0.004, 0.1) * 0.3, -15, 0, hall=0.6)
        for i, pitch in enumerate((74, 78, 81, 86, 90)):
            self.glass(at(S, 62 + 3 * i), pitch, -18, -0.5 + 0.25 * i, 2.4, 0.4, 0.8)
        # It listens. A plucked line follows the melody of the sentence.
        sung = {"zh": (62, 69, 59, 66, 62, 64, 69, 66, 62), "en": (64, 69, 66, 71, 67, 62)}[self.lang]
        for i, ((f, level, _), pitch) in enumerate(zip(SPEECH[self.lang], sung)):
            loud = -14 + 5 * (level - 0.8)
            self.play(at(S, f), "pluck", pitch - 12, loud + 2, 0.5, -0.05, 0.3)
            self.play(at(S, f), "marimba", pitch, loud, 0.6, 0.05, 0.35)
        for k in range(5):
            self.kick(bar(19, 2 * k), -13)
        # Sent. Glass becomes a drop, a drop becomes a hand.
        self.click(at(S, 360), -6, 0.35, 0.8, 0.25)
        self.glass(at(S, 361), 81, -10, 0.35, 2.4, 0.6, 0.6)
        self.glass(at(S, 366), 86, -11, 0.15, 2.4, 0.6, 0.6)
        self.rush(at(S, 368), at(S, 396), 2600, 500, -20, 0.4, (0.2, 0))
        self.boom(at(S, 388), -15, 36.7)
        for i, pitch in enumerate(HAND):
            self.glass(at(S, 390 + 5 * i), pitch + 12, -15 + 0.6 * i, -0.3 + 0.15 * i, 2.2, 0.5, 0.6)
        self.rise(bar(21), bar(22) + 5 / 60, -13, (57, 64, 69))
        self.rush(at(S, 430), at(S, 486), 200, 2400, -18, 0.86)

    def prism(self):
        S = "prism"
        # White light in, ten notes out. A harp made of one chord.
        t = at(S, 5)
        self.boom(t, -5, deep(B7))
        self.bus["air"].add(t, band.riser(0.5, 9000, 700, 5)[::-1], -15, 0, hall=0.3)
        for i, pitch in enumerate(TEN):
            f = 9 + 0.7 * i + 5
            pan = -0.75 + 1.5 * i / 9
            self.glass(at(S, f), pitch + 12, -12, pan, 3.0, 0.7, 0.6)
            self.play(at(S, f), "zither", pitch, -15, 2.2, pan, 0.4)
            self.play(at(S, f), "piano", pitch, -17, 2.2, pan, 0.4)
        self.pad(t, B7, 1.75, -14, 0.8, attack=0.02, release=0.3)
        self.low(t, 35, 1.8, -8, 0.3)
        self.pad(bar(23), SUS, 1.7, -14, 0.9, attack=0.1, release=0.06)
        self.low(bar(23), 33, 1.72, -8.5, 0.5)
        # The team leaves past the lens while the drums wind up.
        for i in range(10):
            f = 138 + 4 * i
            who = [k for k in range(10) if (k * 7) % 10 == i][0]
            pan = -0.8 + 1.6 * who / 9
            self.glass(at(S, f), TEN[i] + 12, -15 + 0.5 * i, pan, 1.2, 0.8, 0.4)
            self.play(at(S, f), "spiccato", TEN[i], -15 + 0.5 * i, 0.2, pan, 0.2)
            self.rush(at(S, f + 20), at(S, f + 62), 260, 2600, -24, 0.8, (pan * 0.4, pan))
        for k, step in enumerate([0, 4, 8, 12, 16, 18, 20, 22, 24, 25, 26, 27]):
            self.kick(bar(22) + 0.083 * (step == 0) + step * 0.125, -11 + 0.42 * k)
        for k in range(12):
            self.snap(bar(23) + k * 0.125, -24 + 0.9 * k)
        self.rise(bar(22, 2), bar(23, 3.5), -8.5, (57, 62, 69, 76))
        self.rush(at(S, 192), at(S, 238), 160, 5200, -10, 0.9)

    def swarm(self):
        chords = [D9, A_C, B7, G9]
        self.boom(bar(24), -4.5, 36.7)
        self.boom(bar(26), -9, deep(B7))
        self.stab(bar(24), D9, -8, 1.2)
        lines = {24: ((0, 78, 2.6), (3, 81, 0.8)), 25: ((0, 76, 2.6), (3, 73, 0.8)), 26: ((0, 74, 1.8), (2, 78, 1.8)), 27: ((0, 71, 1.4), (1.5, 74, 0.9), (2.5, 76, 1.3))}
        for i, chord in enumerate(chords):
            n = 24 + i
            self.groove(n, chord, 1.6, feet=(0, 4, 8, 12), hands=(4, 12), hats=(2, 6, 10, 14, 15), bite=0.7,
                        line=((0, 0, 1.6), (3, 0, 1.4), (6, 12, 1.0), (8, 0, 1.6), (11, 0, 1.4), (14, 7, 1.3)))
            self.pad(bar(n), chord, 1.95, -15.5, 0.85, attack=0.02, release=0.12, low=True)
            for k in range(8):
                pitch = chord[1][(k * 2 + k // 4) % 4]
                self.play(bar(n) + k * 0.25, "spiccato", pitch, -14 - 2 * (k % 2), 0.24, -0.45, 0.16)
                self.play(bar(n) + k * 0.25, "spiccato", chord[1][(k * 2 + 1) % 4] + 12, -17 - 2 * (k % 2), 0.24, 0.45, 0.2)
            for k in (3, 6, 11, 14):
                for j, pitch in enumerate(chord[1]):
                    self.play(bar(n) + k * 0.125, "piano", pitch + (12 if j == 0 else 0), -18 - j, 0.35, -0.2 + 0.15 * j, 0.14)
            for beat, pitch, size in lines[n]:
                self.play(bar(n, beat), "violin", pitch, -12.5, size * 0.5, 0.18, 0.34, release=0.2)
                self.play(bar(n, beat), "violin", pitch - 12, -14, size * 0.5, -0.18, 0.3, release=0.2)
                self.play(bar(n, beat), "piano", pitch, -10, size * 0.5 + 0.2, 0.05, 0.26)
                self.play(bar(n, beat), "piano", pitch + 12, -15, size * 0.5 + 0.2, 0.1, 0.3)
            self.play(bar(n), "cello", chord[0] + 12, -15, 1.9, -0.3, 0.2, release=0.15)
        self.team("swarm")

    def team(self, shot):
        """Every click in the office, in the voice of the hand that makes it."""
        first, length = plan.SHOTS[shot]
        fine = np.arange(0, length, 0.25)
        tau = crew.clock(shot, fine)
        for window, who, f, x, _, _, drag in crew.ACTS:
            if not tau[0] <= f < tau[-1] or shot == "esc" and f >= tau[0] + crew.STOP:
                continue
            t = (first + float(np.interp(f, tau, fine))) / plan.FPS
            pan = float(np.clip(crew.spot(window, x, 0)[0] / 48, -0.85, 0.85))
            self.click(t, -15, pan, 0.4, 0.05)
            self.glass(t, TEN[who] + 12, -12.5, pan, 1.3, 0.75, 0.3)
            self.play(t, "marimba", TEN[who] + (12 if who < 3 else 0), -12.5, 0.6, pan, 0.18)
            if drag:
                for k in range(1, 5):
                    self.glass(t + k * drag[2] / 5 / plan.FPS, TEN[(who + k) % 10] + 12, -23, pan, 0.6, 0.6, 0.25)

    def esc(self):
        S = "esc"
        # One more beat of everything, and then the key wins.
        self.groove(28, D9, 1.6, feet=(0,), hands=(), hats=(2,), steps=range(4), line=((0, 0, 1.6), (3, 0, 1.0)))
        self.pad(bar(28), D9, 0.6, -15.5, 0.85, attack=0.02, release=0.02)
        self.play(bar(28), "violin", 78, -13, 0.6, 0.18, 0.3, release=0.02)
        self.team(S)

    def hush(self):
        """What is left when time stands still. Mixed apart from the band."""
        S = "esc"
        self.key(at(S, 15), -4, 0.0, 1.25, 0.25, 0.10)
        self.key(at(S, 30), -0.5, 0.0, 1.35, 0.45, 0.34)
        self.boom(at(S, 30), -12, 36.7, 0.5)
        # Glass that hangs in the air and does not fade.
        for i, pitch in enumerate((81, 86, 88, 93)):
            t = band.clock(5.0)
            f = band.hertz(pitch)
            y = np.sin(band.TAU * f * t + 0.6 * np.sin(band.TAU * (0.11 + 0.03 * i) * t + i)) * (0.75 + 0.25 * np.sin(band.TAU * (0.17 + 0.05 * i) * t + 2 * i))
            self.bus["pads"].add(at(S, 42), y * band.fade(len(t), 1.3, 1.2) * 0.05, -17 - 2 * i, -0.6 + 0.4 * i, hall=1.0)
        for f, notes, db in ((90, (38, 57), -17), (120, (66,), -18), (150, (69,), -20), (180, (43, 59, 62), -18), (210, (71,), -16), (240, (40, 55, 62), -16), (270, (66,), -16), (300, (45, 57, 62), -17), (330, (64,), -17)):
            for i, pitch in enumerate(notes):
                self.play(at(S, f) + 0.012 * i, "piano", pitch, db, 2.0, -0.15 + 0.15 * i, 0.55)
        self.back(bar(31), (62, 69, 74, 78, 81), 1.3, -11)
        self.rise(bar(30, 2), bar(31), -15, (57, 64))

    def done(self):
        S = "done"
        # Time runs again, and it is late, so it runs.
        self.boom(bar(31), -7, deep(G9))
        self.stab(bar(31), G9, -10, 0.8)
        for beat, chord in ((0, G9), (2, A)):
            self.pad(bar(31, beat), chord, 1.0, -15.5, 0.8, attack=0.02, release=0.08, low=True)
            self.play(bar(31, beat), "cello", chord[0] + 24, -15, 0.95, -0.3, 0.2, release=0.1)
        for k in range(16):
            chord = G9 if k < 8 else A
            self.play(bar(31) + k * 0.125, "spiccato", chord[1][(k * 3) % 4] + (12 if k % 4 == 3 else 0), -15 + 0.3 * k - 2 * (k % 2), 0.2, 0.4 * (-1) ** k, 0.18)
        self.groove(31, G9, 1.4, feet=(0, 4, 8, 12), hands=(4, 12), hats=(2, 6, 10), steps=range(8), bite=0.7, line=((0, 0, 1.6), (3, 0, 1.4), (6, 12, 1.0)))
        self.groove(31, A, 1.4, feet=(0, 4, 8, 12), hands=(4, 12), hats=(2, 6, 10), steps=range(8, 15), bite=0.7, line=((8, 0, 1.6), (11, 0, 1.4)))
        self.play(bar(31), "violin", 74, -13, 0.95, 0.18, 0.3, release=0.15)
        self.play(bar(31, 2), "violin", 76, -12, 0.95, 0.18, 0.3, release=0.12)
        self.team(S)
        for i in range(6):
            self.rush(at(S, 60 + 5 * i), at(S, 98 + 5 * i), 300, 1800, -21, 0.6, (0.7 * (-1) ** i, 0))
        for i, pitch in enumerate(TEN):
            self.glass(at(S, 76 + 4.2 * i), pitch + 12, -17 + 0.4 * i, 0.8 * (-1) ** i * (1 - i / 10), 1.0, 0.7, 0.35)
        self.rise(bar(31, 1.5), bar(32), -11, (57, 64, 69))
        # One card, one hand, one chord.
        self.boom(bar(32), -4.5, 36.7)
        self.kick(bar(32), -4)
        self.key(bar(32), -4, 0.0, 1.7, 0.2)
        self.stab(bar(32), D9, -8.5, 1.7)
        self.pad(bar(32), D9, 1.8, -13.5, 0.8, attack=0.01, release=0.5)
        self.low(bar(32), 38, 1.8, -8, 0.3)
        self.play(bar(32), "violin", 78, -14, 1.7, 0.25, 0.42, release=0.4)
        self.play(bar(32), "violin", 69, -16, 1.7, -0.1, 0.4, release=0.4)
        self.play(bar(32), "cello", 50, -14, 1.7, -0.3, 0.3, release=0.4)
        self.key(at(S, 126), -13, -0.4, 1.3)
        for f, pitch in ((134, 81), (142, 86)):
            self.glass(at(S, f), pitch, -8, -0.35, 2.4, 0.6, 0.5)
            self.play(at(S, f), "marimba", pitch, -13, 0.7, -0.35, 0.3)
        for k in (4, 10, 12):
            (self.snap if k in (4, 12) else self.kick)(bar(32) + k * 0.125, -14 if k in (4, 12) else -8)

    def craft(self):
        S = "craft"
        for i, chord in enumerate((B7, G9, SUS)):
            n = 33 + i
            self.groove(n, chord, -0.8 + 0.6 * i, feet=(0, 7, 10) if i < 2 else (0, 4, 8, 10), hands=(12,) if i == 0 else (4, 12), hats=(2, 6, 10, 14), steps=range(16) if i != 1 else [*range(8), *range(10, 16)], line=((0, 0, 5.4), (7, 0, 1.2), (10, 0, 3.6)))
            self.pad(bar(n), chord, 1.9, -19, 0.4 + 0.15 * i, attack=0.05, release=0.3)
        # The pen writes sixteenths. Every letter of the instruction counts.
        run = [59, 66, 69, 74, 71, 66, 74, 78, 76, 74, 69, 66, 71, 74, 78, 81, 79, 74, 71, 67]
        for k, pitch in enumerate(run):
            t = at(S, craft.BEGIN) + k * 0.125 - craft.BEGIN / 60
            self.play(t, "marimba", pitch, -13 - 2.5 * (k % 4 > 0), 0.5, -0.55 + 1.1 * k / 19, 0.2)
            self.glass(t, pitch + 12, -21, -0.55 + 1.1 * k / 19, 1.0, 0.6, 0.35)
        t = band.clock((craft.END - craft.BEGIN) / 60)
        spark = np.random.default_rng(8).standard_normal(len(t))
        flow = 0.55 + 0.45 * np.sin(band.TAU * 4 * t) * np.sin(band.TAU * 0.7 * t)
        self.bus["foley"].add(at(S, craft.BEGIN), band.band(spark, 5200, 12000) * flow * band.fade(len(t), 0.05, 0.1) * 0.10, -19, 0.1, hall=0.2)
        self.play(bar(34), "violin", 74, -20, 0.9, 0.4, 0.45, release=0.3)
        # The line folds up. A block of glass takes its place.
        self.rush(at(S, 164), at(S, 196), 4200, 300, -13, 0.88)
        self.back(at(S, 195), (62, 66, 69, 74), 0.6, -13)
        self.boom(at(S, 195), -7.5, 36.7)
        for i, pitch in enumerate((62, 69, 74, 78)):
            self.glass(at(S, 195), pitch + 12, -13 - i, -0.3 + 0.2 * i, 2.8, 0.8, 0.55)
        # Four things and a crew fly in, a step higher each time.
        for i, (f, pitch) in enumerate(((210, 74), (225, 76), (240, 78), (255, 81))):
            pan = (-0.45, 0.4, -0.35, 0.3)[i]
            self.rush(at(S, f - 26), at(S, f + 4), 280, 2400, -20, 0.85, (pan * 2, 0))
            self.key(at(S, f), -12, pan * 0.5, 0.9, 0.15)
            self.glass(at(S, f), pitch, -9.5, pan, 2.0, 0.8, 0.4)
            self.play(at(S, f), "marimba", pitch, -11, 0.8, pan, 0.25)
            self.play(at(S, f), "pluck", pitch - 12, -13, 0.6, -pan, 0.2)
        for i in range(10):
            self.glass(at(S, 271 + 3 * i), TEN[i] + 12, -14 + 0.3 * i, -0.4 + 0.09 * i, 1.4, 0.7, 0.35)
        self.click(at(S, 315), -4, 0.25, 1.0, 0.25)
        self.key(at(S, 315), -7, 0.1, 1.8, 0.25)
        self.boom(at(S, 315), -9, deep(A))
        self.stab(at(S, 315), A, -11, 1.0)
        self.glass(at(S, 316), 88, -12, 0.2, 2.8, 0.6, 0.7)

    def agents(self):
        S = "agents"
        self.pad(bar(36), G9, 0.24, -20, 0.3, attack=0.02, release=0.05)
        for i, (f, chord) in enumerate(zip((15, 45, 75, 105), (G9, A, B7, D_F))):
            t = at(S, f)
            self.rush(at(S, f - 16), at(S, f + 2), 600, 3800, -23, 0.85, (0.6, 0.2))
            self.click(t, -6, 0.25, 0.8, 0.2)
            self.boom(t, -12 + i, deep(chord))
            self.stab(t, chord, -10 + 0.5 * i, 0.55)
            self.pad(t, chord, 0.46, -16.5, 0.6 + 0.1 * i, attack=0.01, release=0.05)
            self.low(t, chord[0] + (12 if chord[0] < 31 else 0), 0.36, -8)
            self.kick(t, -5)
            self.snap(t + 0.25, -15 + i)
            self.glass(t, (74, 76, 78, 81)[i] + 12, -13, 0.3, 2.0, 0.7, 0.5)
            for k in range(4):
                self.play(t + k * 0.125, "marimba", chord[1][(k * 3) % 4] + 12, -19, 0.4, 0.4 * (-1) ** k, 0.2)
        self.groove(37, G9, 0.5, feet=(2, 6, 8, 12), hands=(4, 12), steps=range(2, 14), line=((2, 0, 3), (8, 2, 5)))
        self.pad(bar(37, 0.5), G9, 0.74, -17, 0.6, attack=0.02, release=0.15)
        self.pad(bar(37, 2), SUS, 0.95, -16.5, 0.7, attack=0.05, release=0.2)
        for beat, pitch in ((0.5, 71), (1, 74), (1.5, 78), (2, 76), (3, 81)):
            self.play(bar(37, beat), "piano", pitch, -12, 0.8, 0.05, 0.35)
            self.glass(bar(37, beat), pitch + 12, -18, 0.2, 1.6, 0.5, 0.5)
        self.play(bar(37, 0.5), "violin", 74, -18, 0.7, 0.3, 0.4, release=0.2)
        self.play(bar(37, 2), "violin", 76, -17, 0.95, 0.3, 0.4, release=0.2)
        self.rise(bar(37, 1), bar(38), -13, (57, 64))
        self.back(bar(38), (62, 66, 69, 74, 78), 1.0, -13)

    def end(self):
        S = "end"
        # Home. The whole band, but nobody hurries.
        self.boom(bar(38), -5, 36.7)
        for n, beat, chord, size in ((38, 0, D9, 4), (39, 0, A_C, 2), (39, 2, B7, 2), (40, 0, G9, 4), (41, 0, SUS, 2)):
            t = bar(n, beat)
            self.pad(t, chord, size * 0.5 - 0.05, -14.5, 0.7, attack=0.04, release=0.45, low=True)
            self.low(t, chord[0], size * 0.5 - 0.06, -9, 0.2)
            self.stab(t, chord, -11.5, size * 0.45)
            self.kick(t, -6)
            self.play(t, "cello", chord[0] + (12 if chord[0] > 32 else 24), -15, size * 0.5 - 0.05, -0.3, 0.3, release=0.4)
        for n in (38, 39, 40):
            self.snap(bar(n, 1), -17), self.snap(bar(n, 3), -16)
            self.kick(bar(n, 2.5), -10)
            for k in range(16):
                self.shaker(bar(n) + 0.125 * k, (-29, -33, -27, -32)[k % 4], k % 2)
            self.mallets(n, (D9, B7, G9)[n - 38], -21)
        tune = [(38, 0, 69, 0.5), (38, 0.5, 71, 0.5), (38, 1, 74, 0.5), (38, 1.5, 76, 0.5), (38, 2, 78, 2.0), (39, 0, 76, 1.5), (39, 1.5, 74, 0.5), (39, 2, 74, 1.0), (39, 3, 71, 1.0), (40, 0, 71, 0.5), (40, 0.5, 74, 0.5), (40, 1, 76, 0.5), (40, 1.5, 78, 0.5), (40, 2, 81, 2.0), (41, 0, 76, 1.9)]
        for n, beat, pitch, size in tune:
            t = bar(n, beat)
            self.play(t, "piano", pitch, -10, size * 0.5 + 0.3, 0.05, 0.32)
            self.glass(t, pitch + 12, -15, 0.15, 2.0, 0.5, 0.5)
            if size >= 1:
                self.play(t, "violin", pitch, -15, size * 0.5, 0.25, 0.42, release=0.35)
                self.play(t, "violin", pitch - 12, -17, size * 0.5, -0.05, 0.4, release=0.35)
        self.rush(at(S, 20), at(S, 116), 180, 1200, -21, 0.55)
        # The last tap. It is the first click of the film again.
        t = at(S, 420)
        self.click(t, -5, 0.3, 1.0, 0.3)
        self.boom(t, -8, 36.7, 0.4)
        self.kick(t, -7)
        for i, pitch in enumerate((50, 57, 62, 66, 69, 74)):
            self.play(t + 0.010 * i, "piano", pitch, -11 - 0.7 * i, 3.0, -0.3 + 0.12 * i, 0.45)
        self.low(t, 38, 1.5, -10, 0.1)
        self.pad(t, D9, 0.9, -16, 0.6, attack=0.02, release=1.2)
        for i, pitch in enumerate((78, 81, 86, 90)):
            self.glass(t + 0.09 * i, pitch, -13 - i, -0.2 + 0.2 * i, 3.2, 0.5, 0.8)

    # --- the mix ---------------------------------------------------------------------

    def mix(self):
        stop = at("esc", crew.STOP)
        parts = (self.page, self.macro, self.title, self.see, self.verbs, self.paint, self.ask, self.prism, self.swarm, self.esc)
        for part in parts:
            part()
        # Everything the band has played dies on the second press, echoes
        # included. The rest is written after the cut.
        before = self._master()
        n = int(stop * RATE)
        cut = np.ones(len(before))
        k = int(0.010 * RATE)
        cut[n : n + k] = np.linspace(1, 0, k)
        cut[n + k :] = 0
        before = before * cut[:, None]
        self.bus = {name: Bus(LENGTH + 2, 50 + i) for i, name in enumerate(self.bus)}
        self.kicks = []
        for part in (self.hush, self.done, self.craft, self.agents, self.end):
            part()
        whole = before + self._master()
        t = np.arange(len(whole)) / RATE
        return whole * gain(np.interp(t, [bar(b) for b, _ in RIDE], [db for _, db in RIDE]))[:, None]

    def _master(self):
        n = len(self.bus["drums"].dry)
        dip = band.duck(self.kicks, 5.0, 0.13, n)[:, None]
        soft = band.duck(self.kicks, 2.2, 0.10, n)[:, None]
        level = {"drums": 0.0, "bass": 0.0, "keys": 0.5, "strings": 0.0, "pads": -0.5, "foley": 1.0, "air": 0.0}
        total = np.zeros((n, 2))
        hall, room = np.zeros((n, 2)), np.zeros((n, 2))
        for name, bus in self.bus.items():
            ride = dip if name in ("bass", "pads") else soft if name in ("strings", "keys") else 1.0
            x = bus.dry
            if name == "pads":
                x = band.band(x, 130, None, 1)
            elif name == "keys":
                x = band.band(x, 110, None, 1)
            total += x * ride * gain(level[name])
            hall += bus.hall * gain(level[name]) * (ride if name == "pads" else 1.0)
            room += bus.room * gain(level[name])
        total += band.reverb(hall, 2.7, 0.024, 1.0, 7, 200) * gain(-15) + band.reverb(room, 0.75, 0.006, 1.2, 9, 260) * gain(-14)
        return total


def master(x, target=-14.0):
    """Glue, a touch of air, and a level that suits every platform."""
    import pyloudnorm

    x = band.tilt(band.band(x, 30, None, 2), -2.5, 5.0)
    x = band.compress(x, -16, 1.6, 0.020, 0.18, 1.0)
    n = int(LENGTH * RATE)
    x = x[:n]
    x *= np.concatenate([np.ones(n - int(0.5 * RATE)), np.cos(np.linspace(0, np.pi / 2, int(0.5 * RATE)))])[:, None]
    meter = pyloudnorm.Meter(RATE)
    for _ in range(3):
        # AAC lifts single peaks by up to 0.7 dB. The film should still stay
        # below -1 after that, or phones and televisions clip it.
        x = band.limit(x * gain(target - meter.integrated_loudness(x)), -1.9)
    return x


def make(lang):
    out = ROOT / ".cache" / "audio"
    out.mkdir(parents=True, exist_ok=True)
    x = master(Score(lang).mix())
    sf.write(out / f"{lang}.wav", x, RATE, subtype="PCM_24")
    return out / f"{lang}.wav"


if __name__ == "__main__":
    for lang in sys.argv[1:] or plan.LANGUAGES:
        print(make(lang))
