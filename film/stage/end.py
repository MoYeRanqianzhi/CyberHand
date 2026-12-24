"""Out of the glass and back to the name, the promise and the address.
One last tap, then it is yours."""

from kit import *
import pearl

TAG, OPEN, URL, TAP = 120, 240, 300, 420


def build(stage):
    t = stage.t
    stage.close = range(110)
    pearl.set_up(stage, 0.52)
    art = CACHE / "art" / f"end-{stage.lang}"
    scale = 1.75
    press = ease.smooth(ease.ramp(t, TAP - 12, TAP)) * (1 - ease.spring(t, TAP + 4, 40, 0.6) * (t >= TAP + 4))
    rise = ease.smooth(ease.ramp(t, TAP - 44, TAP - 14)) * (1 - ease.smooth(ease.ramp(t, TAP - 12, TAP + 2)))
    tip = np.column_stack([0 * t + 13.15, 0 * t + 0.15, 1.35 + 0.07 * ease.drift(t, 901, 190) + 0.5 * rise - 1.0 * press])
    slow = ease.out(ease.ramp(t, -20, 170), 2.2)
    q = mul(LEAN, quat("x", np.radians(17 + 14 * (1 - slow) + 2.5 * ease.drift(t, 902, 220) - 17 * press)),
            quat("y", np.radians(-13 - 46 * (1 - slow) + 3 * ease.drift(t, 903, 200))))
    hero = Pointer(stage, flow=1.6, clear=0.46, abbe=14, scale=scale, bead=5 + 9 * ease.bell((t - 14) / 12) + 14 * ease.bell((t - TAP - 1) / 6))
    away = ease.bezier(ease.ramp(t, 8, 128), 0.62, 0.0, 0.14, 1.0)
    u = ease.ramp(t, 100, stage.length + 20)
    high = 44 * (1 - away) + (66 + 5 * u) * away
    side = (28 - 10 * ease.ramp(t, 0, 90)) * (1 - away) + (-4 + 4 * u) * away
    tip = hero.clear(tip, q, sight=(high, side))
    hero.move(tip, q)

    light = caustics(stage, "hero", hero.shell, pearl.SUN, pearl.LIGHT, (15.0, -2.8), 6.5)
    pearl.floor(
        stage,
        prints=[dict(path=art / "mark.png", center=(0, 1.55), size=(30, 9)),
                dict(path=art / "tag.png", center=(0, -3.0), size=(16, 3.2), shown=ease.smooth(ease.ramp(t, TAG, TAG + 26))),
                dict(path=art / "open.png", center=(0, -6.2), size=(16, 2.0), shown=0.88 * ease.smooth(ease.ramp(t, OPEN, OPEN + 26))),
                dict(path=art / "url.png", center=(0, -8.15), size=(24, 2.0), shown=0.82 * ease.smooth(ease.ramp(t, URL, URL + 26)))],
        lights=[dict(light, gain=1.9)],
        rings=[((13.15, 0.15), TAP, 5.0, 60)],
        fade=(40, 130), spec=0.05,
    )
    near = tip + turn(q, (0, -TIP * scale * 0.72, 0)) + [0.4, -0.1, -0.4]
    look = near * (1 - away[:, None]) + np.array([0.45, -2.0, 0]) * away[:, None]
    camera(stage, look, np.exp(np.log(18.5 - 2.5 * ease.ramp(t, 0, 60)) * (1 - away) + np.log(88 - 4 * ease.smooth(u)) * away),
           high, side, lens=85, fstop=0.55 * (1 - away) + 0.22 * away, focus=(tip + turn(q, (0, -TIP * scale * 0.5, 0))) * (1 - away[:, None]) + np.array([0, 0, 0.3]) * away[:, None])
