"""Four seconds with nothing but glass and what it does to light."""

from kit import *
import pearl

CUT = 60


def build(stage):
    t = stage.t
    stage.close = range(stage.length)
    CUTS.extend([CUT, 2 * CUT, 3 * CUT])
    k = np.clip(t // CUT, 0, 3)  # which setup
    u = (t - k * CUT) / CUT  # time inside it, 0 to 1
    pick = lambda *rows: np.array(rows, float)[k]
    # The second setup is lit at dusk. On bright paper colored light can
    # only turn white, on indigo it glows like neon. The first and the third
    # get a tinted sheet too, so the clear rim of the glass has something to
    # bend, and the four together run from blue through violet to white.
    sheets = np.array([(0.42, 0.66, 0.92), (0.30, 0.34, 0.86), (0.60, 0.50, 0.92), (0.86, 0.863, 0.87)])[k]
    skies = np.array([(0.66, 0.85, 0.99), (0.955, 0.965, 0.99), (0.83, 0.77, 0.99), (0.955, 0.965, 0.99)])[k]
    pearl.set_up(stage, pick(0.52, 0.16, 0.52, 0.52), pick(1, 0.24, 1, 1) * pearl.LIGHT, backdrop=skies)

    height = pick(1.25, 1.55, 1.5, 1.75) + 0.06 * u
    spin = pick(48, 12, 58, 26) + pick(-7, 24, -8, 4) * u
    pitch = pick(38, 10, 80, 40) + pick(5, 15, 5, -4) * u
    yaw = pick(-16, -14, -24, -300) + pick(9, 30, 13, 286) * np.where(k == 3, ease.out(np.clip(u, 0, 1), 2.6), u)
    q = mul(quat("z", np.radians(spin)), quat("x", np.radians(pitch)), quat("y", np.radians(yaw)))
    # Turn around the middle of the arrow. The tip follows from there.
    middle = np.column_stack([0 * t, 0 * t, height])
    tip = middle + turn(q, (0, TIP, 0))
    pulse = 5 + 11 * ease.bell((t - 10) / 9) + 9 * ease.bell((t - 3 * CUT - 44) / 7)
    hero = Pointer(stage, flow=2.4, clear=0.5, abbe=13, bead=pulse)
    hero.move(tip, q)

    c = (0.62, -0.80)
    light = caustics(stage, "hero", hero.shell, pearl.SUN, pearl.LIGHT, c, 3.6, photons=160e6)
    pearl.floor(stage, lights=[dict(light, gain=pick(1.8, 2.4, 1.8, 1.8))], fade=(6, 30), rough=0.3, spec=0.3, paper=sheets, backdrop=skies)

    pool = np.column_stack([0 * t + 0.66, 0 * t - 0.86, 0 * t])
    which = lambda *rows: np.stack(rows)[k, np.arange(len(t))]
    aim = which(tip * 0.62 + middle * 0.38 + [0.25, 0, 0], pool, tip * 0.42 + middle * 0.58, middle * [1, 1, 0.94])
    focus = which(tip, pool, middle + [0, -0.2, 0], middle)
    camera(
        stage, aim,
        distance=pick(6.6, 7.4, 8.6, 15.4) + pick(-0.9, -0.7, -0.7, -1.6) * u,
        elevation=pick(47, 66, 13, 33) + pick(-6, -6, 3, 2) * u,
        azimuth=pick(-18, 20, 26, -16) + pick(8, -10, -10, 7) * u,
        roll=pick(-6, 0, 6, 0) + pick(4, 0, -3, 0) * u,
        lens=95, fstop=pick(0.5, 0.6, 0.55, 0.6), focus=focus,
    )
