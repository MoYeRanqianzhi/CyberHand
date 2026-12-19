"""《一笔山河》 · 100 BPM, an original instrumental score in D.

The first four notes return in different materials. A piano note becomes
plucked wire, pitched wood, short strings and finally a full piano.
All cue positions are in seconds. Drum notation uses sixteenth notes so
the brush, splice and processor moves can start on their own downbeats.
"""

import numpy as np

from orchestra import RATE, Stage, amp, ease, filter_band, timeline, write

STEP = 0.15

# Bass root and close upper voicing. Bass inversions move beneath common
# piano notes, so a harmony can change while the same note rings on.
D = 38, (54, 57, 61, 64)
B = 35, (50, 57, 61, 66)
G = 31, (50, 54, 59, 69)
F = 30, (50, 57, 62, 64)
E = 28, (50, 55, 59, 66)
A = 33, (52, 57, 59, 62)
CUES = [
    (0.0, D), (2.4, B), (4.8, G), (7.2, F), (9.6, E), (12.0, A),
    (13.2, G), (15.6, F), (16.8, B), (19.2, G), (21.6, A),
    (24.8, B), (27.2, D), (29.6, G), (32.0, E), (34.4, A),
    (35.6, B), (38.0, G), (40.4, A), (41.6, B), (44.0, A),
    (46.4, D), (48.8, G), (51.2, B), (53.6, A), (56.0, D),
]


def foundation(atmosphere, keys):
    """Open and close the stereo field with the lens. Keep the short
    gaps around the edit cuts free of new chord attacks.
    """
    end = [t for t, _ in CUES[1:]] + [60.0]
    for (a, (root, upper)), b in zip(CUES, end):
        b = {24.8: 24.17, 35.6: 35.02, 46.4: 45.94, 56.0: 55.52}.get(b, b)
        duration = b - a
        if a >= 46.4:
            pad, hit = -26, -20
        elif 24.8 <= a < 41.6:
            pad, hit = -33, -27
        else:
            pad, hit = -28, -23
        # Allow space for the single keys at the very end.
        if a == 56.0:
            pad = -31
        for i, note in enumerate(upper):
            pan = (-0.46, 0.28, -0.18, 0.53)[i]
            atmosphere.pad(
                a - 0.19 + i * 0.037, note, pad - 0.61 * i, duration + 0.58, 0.47, pan
            )
            if a < 24.8 or a >= 41.6:
                # Avoid rigid block voicings. Lower fingers arrive a
                # little earlier, higher ones release a little later.
                keys.play(a + (0.057 if a == 0 else 0.014) * i, "piano", note,
                          hit - i * 1.24, duration * 0.89 + i * 0.11, pan * 0.52)
        if a in (0.0, 4.8, 13.2, 16.8, 19.2, 24.8, 38.0, 41.6, 46.4, 51.2, 56.0):
            keys.play(a, "piano", root + (12 if root < 35 else 0), hit + 1.1,
                      min(duration + 0.48, 3.81), -0.12, 0.21)
    for end, note, gain, length, pan in [
        (1.53, 74, -22, 1.12, -0.28), (4.8, 66, -19, 1.24, 0.32),
        (7.68, 69, -26, 0.81, -0.32), (12.78, 76, -23, 0.79, 0.14),
        (16.8, 71, -24, 0.77, 0.27), (19.2, 74, -25, 0.76, -0.28),
        (24.8, 62, -20, 0.67, -0.18), (29.6, 66, -25, 0.71, 0.24),
        (35.58, 47, -20, 0.51, 0.09), (38.46, 59, -22, 0.83, -0.26),
        (41.6, 71, -18, 0.92, 0.24), (46.36, 74, -19, 1.04, -0.25),
        (55.38, 69, -22, 1.23, 0.28),
    ]:
        atmosphere.reverse(end, note, gain, length, pan)


def rhythm(drums, bass):
    """Kick, sub and backbeat. A dotted pickup links the bass to the next
    bar. Shorter measures follow the picture without changing the tempo.
    """
    kicks = []
    # Start, chord, accent in dB, kicks, backbeats and hat accents.
    bars = [
        (0.0, D, -1, [0, 10], [], [14]),
        (2.4, B, -2, [0, 7, 10], [4], [2, 6, 10, 14, 15]),
        (4.8, G, 0, [0, 5, 8, 11], [4, 12], [2, 6, 7, 10, 14]),
        (7.2, F, 0, [0, 6, 10], [4, 12], [2, 3, 6, 10, 13, 14]),
        (9.6, E, 0, [0, 5, 8, 11], [4, 12], [2, 6, 10, 14, 15]),
        (12.0, A, -3, [0], [], [2]),
        (13.2, G, -3, [0], [], []),
        (15.6, F, -3, [0], [], [6]),
        (16.8, B, -1, [0, 5, 12], [8], [2, 6, 7, 10, 14]),
        (19.2, G, -1, [0, 6, 10], [8], [2, 6, 9, 10, 14]),
        (21.6, A, -1, [0, 5, 8, 11], [4, 12], [2, 6, 10, 12, 14, 15]),
        (24.8, B, 1, [0, 5, 8, 10], [4, 12], [0, 2, 6, 7, 10, 14]),
        (27.2, D, 1, [0, 6, 10, 15], [4, 12], [2, 5, 6, 10, 11, 14]),
        (29.6, G, 1, [0, 5, 8, 10], [4, 12], [2, 6, 7, 10, 14, 15]),
        (32.0, E, 1, [0, 6, 9, 11], [4, 12], [0, 2, 6, 9, 10, 14]),
        (34.4, A, 0, [0, 3], [], [1, 2, 3]),
        (35.6, B, 1, [0, 3, 6, 11], [], [3, 7, 10, 14]),
        (38.0, G, 1, [0, 3, 6, 11], [8], [2, 6, 10, 14, 15]),
        (40.4, A, 0, [0, 2, 5], [4], [2, 3, 6, 7]),
        (41.6, B, 1, [0, 5, 8, 11], [4, 12], [2, 6, 7, 10, 14]),
        (44.0, A, 0, [0, 6, 9], [4, 10], [2, 6, 8, 9, 10, 11]),
        (46.4, D, 0, [0, 6, 8, 11], [4, 12], [2, 6, 10, 14]),
        (48.8, G, 0, [0, 5, 8, 10], [4, 12], [2, 3, 6, 10, 14]),
        (51.2, B, 0, [0, 6, 10], [4, 12], [2, 6, 10, 14, 15]),
        (53.6, A, -1, [0, 5, 8], [4], [2, 6, 9, 10]),
        (56.0, D, -2, [0], [], []),
    ]
    for i, (a, chord, db, feet, hands, hats) in enumerate(bars):
        for j, offset in enumerate(feet):
            at = a + offset * STEP
            power = db - (0 if not j else 2.2 if offset in (8, 10) else 3.65)
            drums.kick(at, -7.8 + power, 0.162 if not j else 0.105)
            kicks.append((at, power))
        # Backbeats sit a few milliseconds behind the bass, alternating
        # short rims and wider claps during the call and response.
        for k in hands:
            at = a + k * STEP + (0.011 if k == 4 else 0.006)
            wide = 21.6 <= a < 34.4 or 40.4 <= a < 46.4 or k == 12 and a >= 46.4
            gain = (-16.8 if wide else -18.7) + 0.43 * db + drums.rng.uniform(-0.75, 0.85)
            drums.snap(at, gain - 0.78 * (k == 4), 0.084 * (-1) ** i, wide)
        for k in hats:
            offbeat = k % 2 == 1
            at = a + k * STEP + (0.017 if offbeat else 0.0) + drums.rng.uniform(-0.004, 0.004)
            opened = k == 14 and a in (9.6, 21.6, 29.6, 38.0, 51.2)
            note = 2 if opened else (i + k // 2) % 2
            level = -21.4 + db - 4.4 * offbeat + drums.rng.uniform(-1.6, 1.6)
            drums.play(at, "hat", note, level - 2.2 * opened, 0.196 if opened else 0.094, 0.27, 0.096)
        if (4.8 <= a < 12 or 16.8 <= a < 34.4 or 41.6 <= a < 53.6):
            for k in range(12 if a == 44.0 else 16):
                if (k + 3 * i) % 7 == 0:
                    continue
                at = a + k * STEP + (0.017 if k % 2 else -0.003)
                dbs = [-29, -31, -23.2, -27.1][k % 4] + db + drums.rng.uniform(-2, 1.0)
                drums.play(at, "shaker", k % 2, dbs, 0.156, -0.38 + (k % 2) * 0.17, 0.08)
        root = chord[0]
        form = i % 3
        # Lighter octave pickups contrast with the weight on beat one.
        if a in (0.0, 13.2):
            notes = [(0, 0, 6.7), (10, 0, 2.6)]
        elif a in (12.0, 15.6, 34.4, 40.4):
            notes = [(0, 0, 3.7), (4.5, 12, 1.65)] if a != 34.4 else [(0, 0, 3.1)]
        elif a in (35.6, 38.0, 44.0):
            notes = [(0, 0, 2.6), (3, 0, 2.4), (6.5, 12, 1.3), (8, 0, 3.6)]
        elif a == 56.0:
            notes = [(0, 0, 10.8)]
        elif form == 0:
            notes = [(0, 0, 4.1), (5.5, 12, 1.45), (7, 7, 1), (8, 0, 3), (11, 0, 1.7), (14, 12, 1)]
        elif form == 1:
            notes = [(0, 0, 4.7), (6, 0, 2), (9.5, 7, 1.35), (11, 12, 1.6), (13.5, 7, 1.47)]
        else:
            notes = [(0, 0, 2.85), (3, 12, 1.23), (5, 0, 2.1), (8, 0, 3), (11, 7, 1.05), (14, 12, 1.15)]
        for k, step, duration in notes:
            level = -10.4 + db * 0.66 - (2.4 if step else 0) - (1.55 if root >= 35 else 0)
            bass.bass(a + k * STEP + 0.009, root + step, duration * STEP, level, -1.3 if k == 11 else 0)
    return kicks


def glass(keys, strings):
    # The fourth is a question. The last two notes land on the moving
    # edge of the glass, their shorter echoes crossing the stereo field.
    for at, note, gain, length, pan in [
        (0.074, 69, -13, 0.69, -0.12), (0.456, 74, -14, 0.52, 0.06),
        (0.909, 76, -16, 0.47, 0.23), (1.51, 78, -13, 1.32, -0.03),
        (2.7, 76, -17, 0.53, 0.19), (3.16, 71, -16, 0.56, 0.08),
        (3.60, 74, -13, 1.14, -0.15), (4.34, 69, -19, 0.46, -0.26),
        (4.805, 71, -15, 0.88, 0.02), (5.56, 69, -15, 0.53, -0.09),
        (6.01, 66, -16, 0.51, -0.22), (6.91, 64, -18, 0.33, 0.21),
        (7.21, 66, -14, 1.08, 0.13), (8.71, 69, -15, 0.68, -0.13),
        (9.16, 74, -16, 0.58, -0.04), (9.6, 76, -15, 1.21, 0.14),
        (10.5, 71, -18, 0.58, -0.16), (10.96, 74, -14, 0.81, 0.09),
        (11.72, 71, -18, 0.33, -0.08), (12.0, 69, -15, 0.62, -0.18),
    ]:
        keys.play(at, "piano", note, gain + 0.8, length + 0.97, pan, 0.46)
        keys.keys(at + 0.012, note - 12, gain - 8.6, length, -pan)
        if length > 0.60:
            keys.play(at + 0.45, "piano", note, gain - 12, 0.82, 0.62 if pan < 0 else -0.62, 0.54)
    # The voice meter opens out of a dry, muted pizzicato.
    for a, notes in [
        (1.8, [(0, 50), (2, 57), (3, 66)]),
        (2.4, [(0, 47), (4, 54), (6, 59), (10, 66), (13, 54)]),
        (4.8, [(0, 43), (2, 59), (3, 62), (6, 55), (9, 59), (12, 62), (14, 69)]),
        (7.2, [(0, 42), (2, 57), (3, 62), (6, 54), (8, 64), (11, 62), (13, 57)]),
        (9.6, [(0, 40), (2, 59), (3, 62), (6, 55), (8, 54), (11, 59), (14, 62)]),
        (12.0, [(0, 45), (3, 52), (4, 57)]),
    ]:
        for i, (k, note) in enumerate(notes):
            pan = -0.32 + 0.61 * (i % 2)
            strings.play(a + k * STEP + 0.011 * (k % 2), "pluck", note,
                         -18 if i == 0 else -21 - i % 3, 0.54 if i == 0 else 0.31, pan, 0.173)
    # The last light touches the send arrow and crosses the white cut.
    for j, note in enumerate([57, 62, 64, 69, 74]):
        keys.play(12.765 + j * 0.081, "marimba", note, -26 + j * 1.8, 0.65, -0.48 + 0.21 * j)


def brush(keys, strings):
    # A single wire carries the motif along the contour. The lower
    # register and the space between answers let the paper come through.
    for at, note, gain, length in [
        (13.208, 50, -17, 1.48), (13.37, 57, -13, 1.04),
        (13.816, 62, -14, 1.12), (14.253, 64, -16, 0.78), (14.853, 66, -13, 1.47),
        (15.754, 64, -16, 0.75), (16.212, 62, -17, 0.64),
        (16.8, 59, -14, 1.21), (17.583, 62, -16, 0.73),
        (18.01, 66, -14, 0.63), (18.302, 69, -16, 0.64), (18.756, 71, -16, 0.58),
        (19.207, 74, -14, 1.66), (20.108, 71, -16, 0.74),
        (20.549, 69, -15, 0.94), (21.29, 66, -18, 0.55),
        (21.6, 64, -15, 1.12), (22.357, 62, -17, 0.69),
        (22.806, 57, -15, 1.31), (23.553, 64, -17, 0.51),
    ]:
        pan = keys.rng.uniform(-0.22, 0.19)
        keys.play(at, "zither", note, gain, length, pan, 0.29)
        if length > 1.0:
            keys.play(at + 0.011, "piano", note + 12, gain - 4, length + 0.31, -pan)
    for a, line in [
        (13.2, [(2, 55), (5, 59), (9, 62), (12, 59), (14, 54)]),
        (15.6, [(0, 54), (4, 57), (6, 66)]),
        (16.8, [(0, 47), (3, 54), (6, 62), (9, 54), (11, 57), (14, 62)]),
        (19.2, [(0, 43), (3, 55), (5, 59), (8, 62), (11, 59), (14, 66)]),
        (21.6, [(0, 45), (3, 52), (5, 57), (8, 62), (10, 64), (14, 69)]),
    ]:
        for j, (k, note) in enumerate(line):
            when = a + k * STEP + keys.rng.uniform(-0.006, 0.008)
            pan = (-1) ** j * 0.37
            if k in (0, 3, 9, 11):
                strings.play(when, "pluck", note, -20.0 - j % 3, 0.42, pan)
            else:
                keys.play(when, "marimba", note, -22.0 - j % 3, 0.39, pan)
    for a, note, length in [
        (13.12, 50, 2.61), (15.40, 54, 1.56), (16.68, 59, 2.75),
        (19.02, 55, 2.83), (21.46, 57, 2.61),
    ]:
        strings.play(a, "cello", note, -25.4, length, -0.29, 0.29)
    strings.play(18.58, "violin", 66, -27, 2.89, 0.32, 0.38)
    strings.play(20.88, "violin", 64, -26, 3.24, 0.29, 0.38)
    # The camera first breaks the paper edge during a held breath.
    for j, note in enumerate([57, 62, 64, 69, 71, 74, 76]):
        keys.play(23.85 + j * 0.099, "piano", note, -24 + j * 0.85, 0.52, -0.51 + 0.17 * j, 0.34)


def splice(keys, strings):
    # The edit is a conversation in short bows. Low and high desks
    # trade offbeats. The six individual drop points are the solo line.
    for a, low, high in [
        (24.8, [47, 54, 59, 57], [66, 69, 74, 71]),
        (27.2, [50, 57, 62, 54], [69, 74, 76, 78]),
        (29.6, [43, 50, 55, 59], [71, 74, 78, 76]),
        (32.0, [40, 47, 55, 59], [66, 71, 74, 76]),
    ]:
        for k, i in [(0, 0), (3, 1), (6, 2), (8, 0), (11, 3), (14, 1)]:
            at = a + k * STEP + 0.013 * (k % 2)
            strings.play(at, "spiccato", low[i], -15.6 - 1.1 * i, 0.27, -0.26, 0.169)
            if k in (0, 8):
                strings.play(at + 0.007, "spiccato", low[1], -20, 0.32, 0.15, 0.14)
        for k, i in [(2, 0), (5, 1), (7, 0), (10, 2), (13, 3), (15, 1)]:
            at = a + k * STEP + 0.01 * (k % 2)
            strings.play(at, "pluck", high[i], -19 if k % 2 else -17, 0.27, 0.35, 0.18)
        for j in range(2):
            t = a + 0.755 + j * 0.75
            keys.keys(t, high[j] - 12, -19.5, 0.34, -0.17)
            keys.keys(t + 0.015, high[j + 2] - 12, -21.7, 0.31, 0.32)
    for at, note, pan in [
        (24.8, 69, -0.18), (25.25, 74, 0.05), (25.7, 76, 0.21), (26.3, 78, -0.05),
        (27.61, 74, -0.45), (27.83, 76, 0.47), (28.39, 78, -0.17),
        (29.56, 83, 0.08), (30.35, 81, -0.26), (30.8, 78, 0.15),
        (31.54, 76, 0.14), (32.13, 74, 0.39), (32.75, 71, -0.17),
        (33.2, 69, 0.16), (33.95, 66, 0.12), (34.4, 64, -0.02),
    ]:
        keys.play(at, "marimba", note, -15.4 if note < 79 else -19.2, 0.47, pan, 0.29)
        keys.play(at + 0.009, "piano", note, -16.8, 0.86, -pan, 0.27)
    for k, note in enumerate([45, 52, 57, 64, 69]):
        strings.play(34.4 + k * 0.143, "spiccato", note, -18 + 0.5 * k, 0.21, 0.17 * k - 0.34)


def silicon(keys, strings):
    # The circuit is exposed in two passes. The second lands on the
    # displaced fourth sixteenth of the bar when the whole die is visible.
    for a, low, high in [
        (35.6, (47, 54, 59), (62, 66, 69, 71)),
        (38.0, (43, 50, 55), (59, 62, 66, 74)),
        (40.4, (45, 52, 57), (61, 64, 69, 76)),
        (41.6, (47, 54, 59), (62, 66, 71, 78)),
        (44.0, (45, 52, 57), (64, 69, 74, 81)),
    ]:
        for k in ([0, 11] if a < 40.4 else [0, 5] if a == 40.4 else [0, 3, 8, 11]):
            for j, note in enumerate(low):
                strings.play(a + k * STEP + j * 0.009, "spiccato", note,
                             -16.3 - j - 1.9 * (k != 0), 0.321, -0.33 + 0.29 * j, 0.14)
        # Every second group shifts across the beat. As the rings turn
        # the gaps fill with lighter strokes from the opposite side.
        steps = 8 if a == 40.4 else 13 if a == 44.0 else 16
        for k in range(steps):
            if a < 40.4 and k in (1, 4, 7, 9, 12):
                continue
            note = high[[0, 2, 1, 3, 0, 1, 2, 1][k % 8]]
            db = -19.4 if k % 4 == 0 else -22.8 - k % 3
            pan = (-1) ** k * (0.17 + 0.11 * (k % 3))
            keys.keys(a + k * STEP, note, db, 0.269, pan)
            if k % 4 == 2 and a >= 40.4:
                strings.play(a + k * STEP, "spiccato", note, -20, 0.23, -pan, 0.19)
    for a, note in [(35.6, 35), (38.414, 43), (41.6, 47), (44.0, 45)]:
        keys.play(a, "piano", note, -13, 1.16, -0.07, 0.22)
        keys.play(a + 0.023, "piano", note + 12, -16, 1.41, 0.12, 0.29)
    for i, (a, n, d) in enumerate([
        (38.28, 54, 2.42), (40.09, 57, 1.81), (41.29, 62, 2.71),
        (42.36, 66, 2.16), (43.63, 69, 2.29), (44.34, 76, 1.88),
    ]):
        strings.play(a, "violin" if n >= 62 else "cello", n, -24 + i * 0.47, d, (-1) ** i * 0.36, 0.33)
    for i, n in enumerate([57, 62, 64, 69, 71, 74, 76, 81]):
        keys.play(45.25 + i * 0.093, "piano", n, -26.0 + i * 1.05, 0.61, 0.55 - i * 0.15)


def sail(keys, strings):
    # At the mouth of the moon gate the original cell returns over a
    # wider, bowed counterline. Leave the last three seconds to decay.
    for a, note, db, length in [
        (46.409, 69, -14, 0.89), (46.86, 74, -13, 0.96),
        (47.304, 76, -15, 0.66), (47.902, 78, -12, 1.63),
        (48.81, 83, -14, 1.14), (49.56, 81, -15, 0.93), (50.008, 78, -14, 1.04),
        (50.751, 76, -17, 0.61), (51.196, 74, -13, 1.27),
        (52.101, 71, -15, 0.89), (52.556, 69, -14, 1.28),
        (53.303, 66, -17, 0.79), (53.599, 64, -14, 1.52),
        (54.37, 69, -17, 0.89), (54.811, 71, -16, 0.73),
        (55.398, 69, -16, 1.39), (56.0, 74, -13, 3.72),
    ]:
        keys.play(a, "piano", note, db, length, 0.09, 0.35)
        keys.keys(a + 0.013, note - 12, db - 6.8, length, -0.14)
    for a, cello, middle, high, length in [
        (46.17, 50, 66, 69, 2.97), (48.63, 55, 62, 71, 2.78),
        (51.01, 59, 66, 74, 2.92), (53.39, 57, 64, 76, 2.24),
        (55.88, 50, 62, 69, 3.16),
    ]:
        db = -20.9 if a < 55 else -31.1
        strings.play(a, "cello", cello, db, length, -0.32, 0.31)
        strings.play(a + 0.05, "violin", middle, db - 1.9, length, 0.39, 0.32)
        strings.play(a + 0.08, "violin", high, db - 0.7, length, -0.15, 0.34)
    for a, line in [(46.4, [50, 57, 62, 66]), (48.8, [43, 50, 59, 62]),
                    (51.2, [47, 54, 59, 66]), (53.6, [45, 52, 57, 64])]:
        for i, k in enumerate([0, 3, 6, 10]):
            keys.play(a + k * STEP, "zither", line[i], -22 + i * 0.54, 1.05, -0.39 + i * 0.25)
    keys.play(56.452, "piano", 76, -17, 2.46, 0.15, 0.45)
    keys.play(56.994, "piano", 78, -15, 2.89, -0.16, 0.54)
    keys.play(57.009, "piano", 66, -18, 2.89, 0.21, 0.37)


def refraction(pulse):
    # Short reflections leave just the downbeat in the centre. The
    # near-symmetry of the pattern breaks where a new plane is exposed.
    for a, line in [
        (2.4, [47, 54, 59, 62]), (4.8, [43, 50, 59, 62]),
        (7.2, [42, 50, 57, 62]), (9.6, [40, 47, 59, 62]),
        (16.8, [47, 54, 59, 62]), (19.2, [43, 50, 59, 62]),
        (21.6, [45, 52, 57, 64]),
        (24.8, [47, 54, 59, 62]), (27.2, [50, 57, 62, 66]),
        (29.6, [43, 50, 59, 62]), (32.0, [40, 47, 55, 62]),
        (35.6, [47, 54, 59, 66]), (38.0, [43, 50, 59, 62]),
        (41.6, [47, 54, 59, 66]), (44.0, [45, 52, 57, 64]),
        (46.4, [50, 57, 62, 66]), (48.8, [43, 50, 59, 62]),
        (51.2, [47, 54, 59, 62]), (53.6, [45, 52, 57, 64]),
    ]:
        if a < 24.8:
            phrase = [(3, 2), (6, 1), (7, 3), (10, 2), (14, 3)]
            gain = -24.5 if a < 4.8 or a == 16.8 else -22
        elif a < 34.4:
            phrase = [(0, 0), (1.5, 2), (3, 1), (6, 0), (9, 3), (10, 1), (14, 2)]
            gain = -19.7
        elif a < 46.4:
            phrase = [(0, 0), (2, 0), (3, 2), (5, 1), (7, 0), (8, 1), (9, 2), (11, 0), (14, 3), (15, 1)]
            gain = -14.5 if a < 41.6 else -20.4
        else:
            phrase = [(0, 0), (3, 1), (6, 2), (7, 3), (9, 1), (11, 2), (14, 3)]
            gain = -21.2
        for k, idx in phrase:
            if (a == 44 or a == 53.6) and k > 10:
                break
            pan = [-0.07, 0.37, -0.31, 0.51][idx]
            when = a + STEP * k + 0.011 * (k % 2)
            pulse.prism(when, line[idx], gain - 0.67 * idx, 0.204, pan)
    for at, note, gain, span in [
        (0.013, 38, -14, 1.32), (1.55, 38, -21, 0.78),
        (4.801, 31, -15, 0.88), (13.214, 31, -17, 1.31),
        (16.801, 35, -17, 0.79), (19.21, 31, -17, 0.95),
        (24.804, 35, -14, 1.11), (28.394, 38, -19, 0.47),
        (31.492, 31, -19, 0.67), (35.609, 35, -12, 1.63),
        (38.414, 31, -13, 1.36), (41.604, 35, -14, 1.32),
        (46.412, 38, -14, 1.88), (56.004, 38, -16, 1.52),
    ]:
        pulse.bloom(at, note, gain, span)


def echoes(source):
    # Opposite answers at a dotted eighth and a quarter. Delays sit
    # above the bass, leaving the final chord and the stops intelligible.
    result = np.zeros_like(source)
    band = filter_band(source, 490, 7920)
    for offset, level, pan in [(0.45, 0.21, 0), (0.60, 0.15, 1), (0.90, 0.097, 1)]:
        n = round(offset * RATE)
        result[n:, pan] += level * band[:-n, 1 - pan]
    return result


def record():
    drums, bass, keys, strings, air = (Stage(seed) for seed in [711, 1028, 441, 1880, 620])
    kicks = rhythm(drums, bass)
    foundation(air, keys)
    for section in (glass, brush, splice, silicon, sail):
        section(keys, strings)
    pulse = Stage(3210)
    refraction(pulse)
    # A short, sample-aligned release keeps the head of the kick clear
    # in the mono low end. Longer breaths move the upper parts together.
    duck = np.zeros(len(bass.dry), np.float32)
    t = timeline(0.38)
    envelope = ease(t, 0, 0.008) * ease(t, 0.38, 0.032) ** 2
    for at, db in kicks:
        start = round(at * RATE)
        frame = duck[start : start + len(t)]
        np.maximum(frame, envelope * amp(db * 0.55), out=frame)
    duck = duck[:, None]
    melody = filter_band(keys.master(2.34), 89, 0)
    melody += echoes(melody)
    write("keys", melody)
    string_section = filter_band(strings.master(1.6), 95, 0)
    texture = filter_band(air.master(2.42), 132, 0)
    music = drums.master(0.57) + bass.master(0.53) * amp(-5.4 * duck)
    music += amp(-2.65 * duck) * (melody * 0.94 + string_section * 0.86)
    music += amp(-4.3 * duck) * texture * 1.08
    motion = pulse.master(1.46)
    music += amp(-2.37 * duck) * (motion + echoes(motion))
    # The tightest cuts leave just the sweep of air between scenes.
    clock = timeline()
    for a, b, db in [(12.39, 12.84, -5), (24.15, 24.80, -6),
                     (34.92, 35.60, -10), (45.83, 46.4, -7), (55.18, 55.39, -4)]:
        gap = ease(clock, a, a + (b - a) * 0.48) * ease(clock, b, b - 0.041)
        music *= amp(db * gap[:, None])
    write("music", music)


if __name__ == "__main__":
    record()
