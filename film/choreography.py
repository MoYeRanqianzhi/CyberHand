"""The ten performers work in edit coordinates. Each hand that holds a
clip shares the curve of its grab point with that clip, including on zoom.
"""

from functools import lru_cache

import numpy as np
from scipy.interpolate import PchipInterpolator


def ease(t, a, b):
    u = min(1.0, max(0.0, (t - a) / (b - a)))
    return u * u * (3.0 - 2.0 * u)


def gate(t, a, b, c, d):
    return ease(t, a, b) * ease(t, d, c)


def move(t, a, b, source, target, arc=0):
    s = ease(t, a, b)
    return (
        source[0] * (1 - s) + target[0] * s,
        source[1] * (1 - s) + target[1] * s - 4 * s * (1 - s) * arc,
    )


def seconds(t):
    # The playhead revisits the opening, the voice and painting takes,
    # then rolls into a younger copy of the same editing room.
    if t < 26.14:
        return 24.78
    if t < 27.02:
        return 24.78 - 22.97 * ease(t, 26.14, 27.02)
    if t < 29.31:
        return 1.81 + t - 27.02
    if t < 29.72:
        return 4.10 + 2.02 * ease(t, 29.31, 29.72)
    if t < 30.66:
        return 6.12 + t - 29.72
    if t < 31.40:
        return 7.06 + 17.74 * ease(t, 30.66, 31.40)
    if t < 33.8:
        return 24.80 + t - 31.40
    if t < 34.68:
        return 27.2 + 4.83 * ease(t, 33.8, 34.68)
    if t < 35.04:
        return 32.03 + 3.57 * ease(t, 34.68, 35.04)
    return 35.60


def frame(t):
    return round(seconds(t) * 60)


def playhead(t):
    return 160.0 + 28.0 * seconds(t)


def color(t):
    # A grade passes from warm to cool and back to neutral before the
    # cut. Both the graph handle and its operator reuse the same value.
    temp = (
        1636.0
        + 98.0 * ease(t, 25.82, 26.8)
        - 63.0 * ease(t, 26.87, 27.43)
        + 57.0 * ease(t, 30.78, 31.58)
        - 39.0 * ease(t, 31.78, 32.88)
    )
    contrast = (
        1692.0
        - 82.0 * ease(t, 26.8, 27.8)
        + 125.0 * ease(t, 29.98, 31.02)
        - 38.0 * ease(t, 32.2, 33.08)
    )
    knot = (
        1656.0 + 33.0 * ease(t, 26.13, 27.24) + 27.0 * ease(t, 30.53, 31.87),
        248.0 - 66.0 * ease(t, 26.13, 27.24) + 26.0 * ease(t, 30.53, 31.87),
    )
    return temp, contrast, *knot


# A clip's centre, dimensions, pickup and drop. Source media have enough
# head and tail for trim handles. Time on the main track is 28 units/s.
VIDEO = (26.03, 27.61, (226, 187), (412, 860), (235, 73), -67.0)
MUSIC = (26.46, 28.39, (133, 479), (659, 969), (994, 50), -49.0)
BOAT = (26.25, 27.83, (1482, 789), (1582, 860), (243, 73), 58.0)
TITLE = (28.06, 29.56, (709, 784), (1006, 745), (238, 27), 50.0)
SOUND = (29.94, 31.54, (174, 591), (1091, 1029), (275, 45), -157.0)
END = (30.35, 32.13, (1687, 784), (1773, 860), (131, 73), 43.0)
INSERTS = (VIDEO, MUSIC, BOAT, TITLE, SOUND, END)


def clip(t, item):
    a, b, src, dst, wh, arc = item
    size = ease(t, a, a + 0.36)
    if item == MUSIC:
        # The bin lifts a compact waveform. The full musical phrase
        # unfurls along the audio lane only as it approaches the snap.
        w = 238.0 + (wh[0] - 238.0) * ease(t, 27.75, 28.39)
        h = 49.0
        anchor = move(t, a, b, src, (284, 969), -58.0)
        x, y = anchor[0] + (w - 244.0) * 0.5, anchor[1]
    else:
        w, h = wh
        x, y = move(t, a, b, src, dst, arc)
        if item == VIDEO:
            w = 126.0 + (w - 126.0) * size
        if item in (BOAT, END):
            h = 46.0 + (h - 46.0) * size
        if item == SOUND:
            w = 172.0 + (w - 172.0) * size
    return x, y, w, h


def hold(t, item):
    x, y, w, h = clip(t, item)
    return x - (w - 244.0) * 0.5 if item == MUSIC else x - w * 0.21, y - h * 0.14


def inserts(t):
    return np.array([clip(t, item) for item in INSERTS], np.float32)


def levels(t):
    trim = (
        1157.0
        - 114.0 * ease(t, 26.06, 27.14)
        + 96.0 * ease(t, 28.48, 29.48)
        + 47.0 * ease(t, 31.1, 32.0)
    )
    fader = (
        923.0 - 11.0 * ease(t, 26.35, 27.48) + 8.0 * ease(t, 28.72, 29.66) - 6.0 * ease(t, 31.28, 32.14)
    )
    split = 1283.0 + 134.0 * ease(t, 27.67, 28.91) - 46.0 * ease(t, 30.44, 31.24)
    fade = 564.0 + 162.0 * ease(t, 28.15, 29.42) - 80.0 * ease(t, 30.38, 31.97)
    return trim, fader, split, fade


@lru_cache(maxsize=16)
def track(keys):
    points = np.array(keys)
    return PchipInterpolator(points[:, 0], points[:, 1:])


def path(t, *keys):
    return track(keys)(min(keys[-1][0], max(keys[0][0], t)))


def crew(t):
    """Animate in bursts with rests, snap points and independent offsets.

    Keep a hand attached during each drag. At other times a Hermite curve
    carries it to the following tool without overshooting its hit area.
    """
    temp, contrast, kx, ky = color(t)
    trim, fader, split, fade = levels(t)
    v, m, b, tt, fx, e = INSERTS
    take = lambda c, when: (when, *hold(when, c))

    def hand(i, pos, intervals):
        press = max(
            (gate(t, a - 0.052, a + 0.035, b - 0.02, b + 0.084) for a, b in intervals), default=0.0
        )
        visible = gate(
            t,
            25.08 + 0.045 * (i % 5),
            25.74 + 0.057 * (i % 5),
            33.42 + 0.056 * (i % 3),
            34.25 + 0.09 * (i % 4),
        )
        return *pos, press, visible

    # 远山 inserts the voice take, then sets the music's fade point.
    x = path(
        t,
        (25.3, 33, 314),
        take(v, v[0]),
        take(v, v[1]),
        (27.95, 445, 908),
        (28.15, 564, 953),
        (29.42, 726, 953),
        (29.97, 656, 990),
        (30.38, 726, 953),
        (31.97, 646, 953),
        (32.42, 578, 1009),
        (33.5, 372, 1001),
    )
    if v[0] < t < v[1]:
        x = hold(t, v)
    if 28.15 < t < 29.42 or 30.38 < t < 31.97:
        x = (fade, 953)
    row = [hand(0, x, [(v[0], v[1]), (28.15, 29.42), (30.38, 31.97)])]

    # 朝霞 rides the temperature slider.
    x = path(
        t,
        (25.07, 1758, 303),
        (25.82, 1636, 392),
        (27.43, 1671, 392),
        (28.21, 1819, 498),
        (29.66, 1535, 530),
        (30.78, 1671, 392),
        (32.88, 1689, 392),
        (33.64, 1772, 509),
    )
    if 25.82 < t < 27.43 or 30.78 < t < 32.88:
        x = (temp, 392)
    row.append(hand(1, x, [(25.82, 27.43), (30.78, 32.88)]))

    # 松林 brings the score from the media bin and returns to the clips.
    x = path(
        t,
        (25.1, 327, 571),
        (25.92, 229, 474),
        take(m, m[0]),
        take(m, m[1]),
        (28.83, 194, 992),
        (29.51, 82, 926),
        (30.28, 87, 639),
        (31.06, 120, 316),
        (31.6, 311, 297),
        (32.35, 85, 187),
        (32.93, 190, 73),
        (33.7, 288, 187),
    )
    if m[0] < t < m[1]:
        x = hold(t, m)
    row.append(hand(2, x, [(m[0], m[1]), (29.48, 29.56), (31.54, 31.63), (32.91, 32.99)]))

    # 雁阵 sets two points on the luminance curve.
    x = path(
        t,
        (25.05, 1512, 121),
        (26.13, 1656, 248),
        (27.24, 1689, 182),
        (28.24, 1802, 117),
        (29.32, 1691, 150),
        (30.53, 1689, 182),
        (31.87, 1716, 208),
        (32.6, 1752, 116),
        (33.62, 1579, 125),
    )
    if 26.13 < t < 27.24 or 30.53 < t < 31.87:
        x = (kx, ky)
    row.append(hand(3, x, [(26.13, 27.24), (30.53, 31.87), (32.55, 32.64)]))

    # 流云 promotes the title from the effects lane to the caption lane.
    x = path(
        t,
        (25.15, 319, 75),
        (26.62, 526, 791),
        take(tt, tt[0]),
        take(tt, tt[1]),
        (30.17, 1051, 744),
        (30.76, 1330, 742),
        (31.44, 1192, 739),
        (32.31, 1386, 676),
        (33.47, 1475, 733),
    )
    if tt[0] < t < tt[1]:
        x = hold(t, tt)
    row.append(hand(4, x, [(tt[0], tt[1]), (30.12, 30.22), (32.24, 32.35)]))

    # 江水 shuttles the playhead to check the cut, then lets it roll.
    x = path(
        t,
        (25.18, 1190, 585),
        (25.93, 941, 659),
        (26.14, 854, 712),
        (27.02, 210.68, 712),
        (27.37, 132, 623),
        (28.48, 256, 669),
        (29.31, 274.8, 712),
        (29.72, 331.36, 712),
        (30.12, 360, 678),
        (30.66, 357.68, 712),
        (31.4, 854.4, 712),
        (32.06, 953, 620),
        (32.66, 1033, 612),
        (33.14, 946, 662),
        (33.8, 921.6, 712),
        (34.68, 1056.84, 712),
    )
    pulls = [(26.14, 27.02), (29.31, 29.72), (30.66, 31.40), (33.8, 34.68)]
    if any(a < t < b for a, b in pulls):
        x = (playhead(t), 712.0)
    row.append(hand(5, x, pulls + [(32.05, 32.14)]))

    # 沙洲 adjusts the dialogue gain and checks the recording envelope.
    x = path(
        t,
        (25.3, 758, 997),
        (26.35, 514, 923),
        (27.48, 514, 912),
        (28.18, 773, 886),
        (28.72, 514, 912),
        (29.66, 514, 920),
        (30.42, 359, 895),
        (31.28, 514, 920),
        (32.14, 514, 914),
        (32.78, 300, 926),
        (33.58, 226, 871),
    )
    if 26.35 < t < 27.48 or 28.72 < t < 29.66 or 31.28 < t < 32.14:
        x = (514.0, fader)
    row.append(hand(6, x, [(26.35, 27.48), (28.72, 29.66), (31.28, 32.14)]))

    # 烟雨 rolls the out point of a translucent overlay.
    x = path(
        t,
        (25.28, 1334, 692),
        (26.06, 1157, 793),
        (27.14, 1043, 793),
        (27.78, 978, 836),
        (28.48, 1043, 793),
        (29.48, 1139, 793),
        (30.19, 943, 854),
        (31.10, 1139, 793),
        (32.0, 1186, 793),
        (32.72, 981, 873),
        (33.64, 846, 865),
    )
    if 26.06 < t < 27.14 or 28.48 < t < 29.48 or 31.10 < t < 32.0:
        x = (trim, 793.0)
    row.append(hand(7, x, [(26.06, 27.14), (28.48, 29.48), (31.10, 32.0)]))

    # 竹影 trims the room tone, then carries the short paper foley.
    x = path(
        t,
        (25.12, 1746, 1008),
        (26.08, 1592, 982),
        (27.67, 1283, 967),
        (28.91, 1417, 967),
        (29.34, 786, 649),
        take(fx, fx[0]),
        take(fx, fx[1]),
        (32.02, 1134, 1012),
        (32.43, 1346, 952),
        (33.58, 1446, 1004),
    )
    if 27.67 < t < 28.91:
        x = (split, 967.0)
    if fx[0] < t < fx[1]:
        x = hold(t, fx)
    row.append(hand(8, x, [(27.67, 28.91), (fx[0], fx[1]), (32.39, 32.48)]))

    # 归帆 drops two picture clips into matching gaps in the main lane.
    x = path(
        t,
        (25.3, 1448, 922),
        take(b, b[0]),
        take(b, b[1]),
        (28.66, 1627, 930),
        (29.35, 1450, 894),
        take(e, e[0]),
        take(e, e[1]),
        (32.64, 1644, 809),
        (33.71, 1611, 951),
    )
    if b[0] < t < b[1]:
        x = hold(t, b)
    if e[0] < t < e[1]:
        x = hold(t, e)
    row.append(hand(9, x, [(b[0], b[1]), (e[0], e[1])]))
    return np.asarray(row, np.float32)


def lens(t):
    # (screen X, Y, visible height) and (yaw, pitch, roll). Two smooth
    # legs overlap during the hand-off from the bin to the timeline.
    camera = path(
        t,
        (24.8, 960, 342.5, 513),
        (24.91, 960, 342.5, 514),
        (25.62, 913, 513, 1196),
        (26.03, 912, 512, 1292),
        (26.57, 528, 504, 749),
        (26.89, 355, 619, 483),
        (27.34, 383, 794, 384),
        (27.91, 414, 890, 331),
        (28.32, 575, 911, 292),
        (29.06, 918, 842, 348),
        (29.54, 1044, 783, 416),
        (30.02, 1030, 629, 764),
        (30.64, 929, 535, 1128),
        (31.53, 957, 433, 1416),
        (32.68, 970, 448, 1435),
        (33.5, 969, 436, 1411),
        (34.09, 959, 511, 1155),
        (34.66, 956, 445, 909),
        (35.15, 960, 352, 601),
        (35.59, 960, 342.5, 513),
        (35.6, 960, 342.5, 513),
    )
    rot = path(
        t,
        (24.8, 0, 0, 0),
        (24.91, 0, 0, 0),
        (25.58, 0.312, -0.124, 0.065),
        (26.01, 0.223, -0.081, 0.035),
        (26.82, -0.49, 0.238, -0.16),
        (27.84, -0.74, 0.41, -0.205),
        (28.75, -0.494, 0.332, -0.106),
        (29.51, 0.419, 0.46, 0.149),
        (30.46, 0.281, 0.107, 0.079),
        (31.54, -0.119, 0.048, -0.021),
        (32.9, 0.057, 0.032, 0.018),
        (33.71, 0.153, 0.071, 0.037),
        (34.58, -0.22, 0.13, -0.052),
        (35.05, -0.111, 0.02, -0.017),
        (35.57, 0, 0, 0),
        (35.6, 0, 0, 0),
    )
    return tuple(camera), tuple(rot)
