"""Who does what, and when, while the launch comes together.

Ten agents share six windows. Every entry is a click: the window, the agent,
the frame, the spot in window pixels and what it causes. The windows read the
same list, so a box is ticked on the frame a pointer touches it. The sound
reads it too. Frames count working time on a grid of eighth notes.

Working time is not film time. It runs through `swarm`, stands still when
Esc is pressed twice in `esc`, and hurries to catch up in `done`.
"""

import numpy as np

import ease
import plan

E = 15  # an eighth note
STOP = 30  # frame of `esc` on which the second press lands
PRESSES = (15, STOP)
LAST = plan.SHOTS["swarm"][1] + plan.SHOTS["done"][1] - 1

# Window size in CSS pixels, then the center and height on stage. A stage
# unit is ten pixels.
WINDOWS = {
    "plan": (360, 224),
    "slides": (320, 210),
    "sheet": (270, 206),
    "mail": (236, 214),
    "dates": (250, 196),
    "poster": (168, 224),
}
PLACES = {
    "slides": (-25.1, 12.7, 2.2),
    "sheet": (7.6, 12.7, 1.1),
    "poster": (32.7, 12.7, 3.0),
    "mail": (-33.7, -12.1, 1.5),
    "plan": (-0.7, -12.1, 2.6),
    "dates": (33.0, -12.1, 1.3),
}

# Agents follow palette.AGENTS: red, orange, amber, green, jade, teal, blue,
# indigo, violet, pink. A fourth number pair drags for that many frames.
ACTS = [
    ("plan", 6, 2, 247, 153, "check3"),
    ("plan", 6, 8, 327, 177, "live"),
    ("plan", 6, 15, 170, 72, "field"),
    ("plan", 6, 24, 243, 72, "ghost"),
    ("plan", 6, 33, 306, 201, "volume", (23, 0, 40)),
    ("plan", 6, 37, 312, 72, "send"),
    ("slides", 8, 1, 250, 100, "photo"),
    ("slides", 8, 9, 40, 96, "page2"),
    ("slides", 8, 17, 214, 150, "bars"),
    ("slides", 8, 26, 40, 138, "page3"),
    ("slides", 9, 3, 118, 70, "title"),
    ("slides", 9, 12, 120, 66, "title2"),
    ("slides", 9, 21, 284, 22, "theme"),
    ("slides", 9, 28, 190, 104, "title3"),
    ("slides", 9, 35, 150, 134, "sub3"),
    ("sheet", 3, 1, 126, 62, "fill1", (0, 108, 63)),
    ("sheet", 3, 11, 189, 62, "fill2", (0, 108, 63)),
    ("sheet", 3, 31, 252, 62, "fill3", (0, 108, 63)),
    ("sheet", 4, 5, 236, 21, "chart"),
    ("sheet", 4, 16, 112, 182, "sum1"),
    ("sheet", 4, 24, 175, 182, "sum2"),
    ("sheet", 4, 36, 238, 182, "sum3"),
    ("mail", 1, 2, 90, 47, "to"),
    ("mail", 1, 7, 84, 100, "body"),
    ("mail", 1, 33, 196, 190, "post"),
    ("mail", 2, 5, 70, 78, "subject"),
    ("mail", 2, 17, 62, 156, "attach"),
    ("mail", 2, 27, 118, 114, "mark"),
    ("dates", 5, 3, 60, 82, "a"),
    ("dates", 5, 9, 100, 117, "b"),
    ("dates", 5, 15, 140, 83, "c"),
    ("dates", 5, 22, 180, 137, "d"),
    ("dates", 5, 27, 140, 105, "grow", (0, 18, 26)),
    ("dates", 5, 34, 220, 115, "e"),
    ("poster", 0, 4, 88, 74, "sun"),
    ("poster", 0, 13, 70, 176, "words"),
    ("poster", 0, 23, 140, 40, "color"),
    ("poster", 0, 30, 112, 160, "big", (14, 12, 24)),
    ("poster", 7, 8, 60, 122, "hill"),
    ("poster", 7, 18, 116, 134, "boat"),
    ("poster", 7, 33, 60, 204, "date"),
]
ACTS = [(w, a, n * E, x, y, what, *(rest or [None])) for w, a, n, x, y, what, *rest in ACTS]

# Where a hand waits between two clicks, so that it does not stand on the hand
# or on the name of a colleague: agent, eighth note of arrival, window pixels.
WAITS = {1: (25, 176, 170), 3: (19, 232, 112)}

# The name on each cursor, in the same order as the colors.
NAMES = {
    "zh": ["海报", "邀请", "审稿", "预算", "核算", "日程", "统筹", "插画", "演示", "文案"],
    "en": ["Poster", "Invites", "Proof", "Budget", "Totals", "Schedule", "Lead", "Artwork", "Slides", "Copy"],
}


def times(window):
    return {what: f for w, _, f, _, _, what, _ in ACTS if w == window}


def clock(shot, t):
    """Working time on frame `t` of a shot."""
    t = np.asarray(t, float)
    begin = plan.SHOTS["swarm"][1]
    if shot == "swarm":
        return t
    brake = 3.0
    if shot == "esc":
        after = np.maximum(t - STOP, 0)
        return begin + np.minimum(t, STOP) + brake * (1 - np.exp(-after / brake))
    s = np.maximum(t, 0)
    return np.minimum(begin + STOP + brake + 1.7 * (s - 8 * (1 - np.exp(-s / 8))), LAST)


def spot(window, x, y):
    """Window pixels to a point on the stage."""
    (w, h), (cx, cy, _) = WINDOWS[window], PLACES[window]
    return np.array([cx + (x - w / 2) * 0.1, cy + (h / 2 - y) * 0.1])


FINE = np.arange(-60, LAST + 40, 0.5)


def journey(agent):
    """Where one agent is on the FINE clock: x and y on the stage, height
    over the window below, and how hard it presses.

    A hand rests where it last worked, leaves as late as it can afford to,
    and arrives a moment before the beat.
    """
    acts = [a for a in ACTS if a[1] == agent]
    if agent in WAITS:
        n, x, y = WAITS[agent]
        acts.append((acts[0][0], agent, n * E, x, y, None, None))
    acts.sort(key=lambda a: a[2])
    t, rng = FINE, np.random.default_rng(40 + agent)
    here = spot(acts[0][0], acts[0][3], acts[0][4])
    # They came past the lens, so they drop in from above.
    start = here + rng.uniform(-1, 1, 2) * [16, 10] + [0, -6]
    at = np.broadcast_to(start, (len(t), 2)).copy()
    high = np.full(len(t), 46.0)
    press = np.zeros(len(t))
    left, from_, lift = acts[0][2] - 46 - 4 * (agent % 3), start, 46.0
    for k, (w, _, f, x, y, what, drag) in enumerate(acts):
        goal = spot(w, x, y)
        path = goal - from_
        far = float(np.hypot(*path))
        go = left if k == 0 else max(left, f - np.clip(20 + 1.5 * far, 26, 52))
        s = ease.smoother(ease.ramp(t, go, f - 3)) if k else ease.bezier(ease.ramp(t, go, f - 2), 0.3, 0.0, 0.15, 1.0)
        side = np.array([-path[1], path[0]]) * (0.10 if k % 2 else -0.10)
        now = t >= go
        at[now] = (from_ + path * s[:, None] + side * np.sin(np.pi * s)[:, None])[now]
        hop = 1.0 + 0.05 * far
        high[now] = (lift * (1 - s) + 2.0 * s if k == 0 else 2.0 + hop * np.sin(np.pi * s))[now]
        hold = 5
        if drag:
            # The hand carries the thing it has grabbed.
            move = np.array([drag[0], -drag[1]]) * 0.1
            pull = ease.ramp(t, f, f + drag[2]) if abs(drag[1]) > 60 else ease.out(ease.ramp(t, f, f + drag[2]), 3)
            at[t >= f] += (move * pull[:, None])[t >= f]
            goal, hold = goal + move, drag[2]
        down = ease.smooth(ease.ramp(t, f - 4, f)) * (1 - ease.smooth(ease.ramp(t, f + hold, f + hold + 9)))
        press = np.maximum(press, down * (what is not None))
        from_, lift, left = goal, 2.0, f + hold + 9
    calm = ease.smooth(ease.ramp(t, acts[0][2], acts[0][2] + 20))
    drift = np.column_stack([ease.drift(t, 300 + agent, 190), ease.drift(t, 320 + agent, 230)]) * 0.16
    at += drift * (calm * (1 - press))[:, None]
    high = high * (1 - press) + 0.22 * press
    return at, high, press


def follow(values, response=13.0):
    """The same path through a critically damped spring, for things that
    hang on to a moving hand."""
    dt = FINE[1] - FINE[0]
    w = 2 * np.pi / response
    x, v, out = values[0].astype(float), np.zeros(values.shape[1]), np.empty(values.shape)
    for i, goal in enumerate(values):
        v = v + (w * w * (goal - x) - 2 * w * v) * dt
        x = x + v * dt
        out[i] = x
    return out


def sample(values, tau):
    """Read a FINE track at any working time."""
    values = np.asarray(values)
    if values.ndim == 1:
        return np.interp(tau, FINE, values)
    return np.column_stack([np.interp(tau, FINE, values[:, i]) for i in range(values.shape[1])])
