"""A page, seen flat from above, and the moment it turns out to be a room."""

from kit import *
import pearl

WAKE = 360


def build(stage):
    t = stage.t
    stage.close = range(WAKE, stage.length)
    pearl.set_up(stage)
    tip = stage.cue("tip")
    close = stage.cue("close")
    size = (40.0, 22.5)

    # Waking lifts the arrow off the page and lets it breathe.
    up = ease.swing(ease.ramp(t, WAKE + 6, WAKE + 96))
    press = ease.bell((t - WAKE) / 5.0)
    height = 0.24 + 1.25 * up - 0.15 * press + 0.05 * up * ease.drift(t, 3, 150)
    where = tip + np.column_stack([0.10 * up, -0.35 * up, height])
    q = mul(LEAN, quat("x", np.radians(24) * up + np.radians(3) * up * ease.drift(t, 5, 190)),
            quat("y", np.radians(-15) * up + np.radians(3) * up * ease.drift(t, 6, 170)))
    wake = ease.smooth(ease.ramp(t, WAKE, WAKE + 46))
    hero = Pointer(stage, wake=wake, flow=1.0, bead=9 * press + 5 * ease.smooth(ease.ramp(t, WAKE, WAKE + 20)))
    hero.move(where, q)

    lamp = pearl.SUN
    middle = (tip[-1, 0] + 0.8, tip[-1, 1] - 1.6)
    light = caustics(stage, "hero", hero.shell, lamp, pearl.LIGHT, middle, 4.2)
    art = CACHE / "art" / f"page-{stage.lang}"
    still = 326
    sharp = (t >= still).astype(float)
    pearl.floor(
        stage,
        prints=[dict(path=art / "0000.png", center=(0, 0), size=size, frames=still + 1),
                dict(path=art / "close.png", center=close, size=(18.0, 10.125), shown=sharp)],
        lights=[dict(light, gain=ease.smooth(ease.ramp(t, WAKE + 8, WAKE + 50)) * 1.9)],
        rings=[((tip[WAKE + 1, 0], tip[WAKE + 1, 1]), WAKE)],
        center=(tip[-1, 0], tip[-1, 1]), spec=0.05,
    )

    # From a flat page far below to the space around the glass. Distance
    # shrinks by equal ratios, so the approach never seems to speed up.
    dive = ease.bezier(ease.ramp(t, WAKE + 10, stage.length + 26), 0.55, 0.0, 0.25, 1.0)
    end = where[-1] + [0.35, -0.75, -0.55]
    target = end * dive[:, None] ** 0.8
    push = 1 - 0.012 * ease.smooth(ease.ramp(t, 0, WAKE))
    distance = np.exp(np.log(size[0] * 85 / 36 * push) * (1 - dive) + np.log(15.5) * dive)
    camera(stage, target, distance, 90 - 50 * dive, -21 * dive, lens=85, fstop=0.55, focus=where + [0.3, -0.6, 0])
