"""The pointer crosses an empty page and its light develops the name."""

from kit import *
import pearl

ARRIVE = 104
TAG = 120


def build(stage):
    t = stage.t
    pearl.set_up(stage, 0.52)
    art = CACHE / "art" / f"title-{stage.lang}"
    scale = 1.75

    # One long breath from the left edge to the end of the word, high over
    # the first letters and settling just past the last one.
    x = ease.track(t, [(-30, -24.0), (ARRIVE, 13.15)], lambda s: ease.bezier(s, 0.30, 0.10, 0.22, 1.0))
    go = ease.ramp(t, -30, ARRIVE)
    settle = ease.smooth(ease.ramp(t, 58, ARRIVE + 24))
    y = 1.9 + 1.5 * np.sin(np.pi * go) * (1 - go) - 1.75 * settle
    z = 2.5 - 1.15 * settle + 0.07 * ease.drift(t, 11, 170)
    speed = np.gradient(x)
    tip = np.column_stack([x, y, z])
    bank = np.radians(np.clip(speed * 52, 0, 34))
    q = mul(quat("y", bank * 0.75), LEAN,
            quat("x", np.radians(17 + 2.5 * ease.drift(t, 12, 200))),
            quat("y", np.radians(-13 + 3 * ease.drift(t, 13, 180))))
    hero = Pointer(stage, flow=1.6, clear=0.46, abbe=14, scale=scale, bead=5 + 10 * ease.bell((t - TAG) / 8))
    u = ease.ramp(t, 0, stage.length)
    high, side = 63 - 5 * u, -7 + 6 * u
    # At rest the arrow stands on its two lower points, just above the paper.
    hero.move(hero.clear(tip, q, sight=(high, side)), q)

    middle = np.column_stack([x + 2.0, y - 3.0])
    light = caustics(stage, "hero", hero.shell, pearl.SUN, pearl.LIGHT, middle, 6.5)
    pearl.floor(
        stage,
        prints=[dict(path=art / "mark.png", center=(0, 1.55), size=(30, 9), front=x + 1.2 + 6 * ease.smooth(ease.ramp(t, ARRIVE - 8, ARRIVE + 34))),
                dict(path=art / "tag.png", center=(0, -3.0), size=(16, 3.2), shown=ease.smooth(ease.ramp(t, TAG, TAG + 26)))],
        lights=[dict(light, gain=1.9)],
        fade=(40, 130), spec=0.05,
    )
    camera(stage, (0.45, -0.55, 0), 92 - 7 * ease.smooth(u), high, side, lens=85, fstop=0.22, focus=(0, 0, 0.3))
