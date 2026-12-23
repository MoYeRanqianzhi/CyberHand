"""Two taps on one key and the whole room holds its breath.

The shot opens on the key with the office busy behind it. On the second tap
time stops, the light goes down, and the lens drifts through hands, rings
and numbers that hang where they were.
"""

from kit import *
from keys import ink, keycap, legend
from office import Office
from prep.crew import PRESSES, STOP

KEY = np.array([0.0, -37.0, 0.0])


def build(stage):
    t = stage.t
    hush = ease.smooth(ease.ramp(t, STOP, STOP + 34))
    wave = [((KEY[0], KEY[1]), PRESSES[0], 15.0, 40, 0.8), ((KEY[0], KEY[1]), STOP, 130.0, 110, 1.5)]
    Office(stage, mood=hush, rings=wave)

    # The only thing in the room that still answers.
    big = 3.4
    root = add("Esc", None, loc=tuple(KEY + [0, 0, 0.12]), scale=big)
    cap = add("EscCap", keycap("esc", w=2.05), root, paint("EscCap", (0.86, 0.87, 0.95), rough=0.42, spec=0.2))
    travel = 0 * t
    for at in PRESSES:
        travel = np.maximum(travel, ease.out(ease.ramp(t, at - 4, at), 2) - ease.spring(t, at + 4, 11, 0.62) * (t >= at + 4))
    pose(cap, np.column_stack([0 * t, 0 * t, -0.36 * np.clip(travel, -0.1, 1)]))
    lit = np.where(t >= STOP, 0.35 + 0.65 * np.exp(-np.maximum(t - STOP, 0) / 40), 0) + 0.9 * ease.bell((t - PRESSES[0]) / 5) * (t < STOP - 4)
    legend(cap, "esc", stage.words("office")["esc"], (0, 0, 0.905), ink(stage, "EscInk", (0.03, 0.03, 0.07), (0.30, 0.62, 1.0), np.clip(lit, 0, 1)))

    away = ease.bezier(ease.ramp(t, STOP + 2, STOP + 170), 0.42, 0.0, 0.10, 1.0)[:, None]
    slow = ease.ramp(t, STOP, stage.length)[:, None]
    near, far = np.array(KEY + [0.6, 2.0, 2.6]), np.array([-2.5, 3.0, 5.0])
    look = near * (1 - away) + (far + [5.0, 1.5, 0.0] * slow) * away
    a, s = away[:, 0], slow[:, 0]
    camera(stage, look,
           distance=(24 - 1.5 * ease.ramp(t, 0, STOP)) * (1 - a) + (104 - 12 * s) * a,
           elevation=21 * (1 - a) + (29 - 6 * s) * a,
           azimuth=-15 * (1 - a) + (-32 + 56 * ease.smooth(s)) * a,
           lens=45, fstop=0.09 * (1 - a) + 0.15 * a, focus=np.array(KEY + [0, -0.6, 3.1]) * (1 - away) + look * away)
