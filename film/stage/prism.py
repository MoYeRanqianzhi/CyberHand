"""One white beam goes into the pointer. Ten hands come out of it."""

from kit import *
import dusk

HIT = 5
FAN = 9
LEAVE = 138
SCALE = 3.3


def poise(t):
    """How the pointer hangs in the dark before anything happens: its middle,
    its rotation about z and y in degrees and the light in its tip. The shot
    before this one ends in the same pose."""
    middle = np.column_stack([0 * t, 0 * t, 0.10 * ease.drift(t, 71, 200)])
    z = -3 + 9 * ease.smooth(ease.ramp(t, 10, 200))
    y = -14 + 14 * ease.smooth(ease.ramp(t, -10, 40))
    return middle, z, y, 26 * ease.bell((t - HIT) / 6)


GLASS = dict(flow=2.6, clear=0.5, abbe=9)
NIGHT = 0.85
LOOK, FAR, HIGH, SIDE = np.array([0, 0, -0.35]), 59, 3, -2  # the first camera


def beam(name, points, width, color, strength, stage, reach, fade=None, halo=8.0, depth=0.0):
    """A shaft of light hanging in thin haze.

    Its cross section is a narrow bright core on a wide, faint skirt, and
    both fall off to nothing, so the shaft has no edge. `reach` runs from 0
    to 1 as the front travels, `depth` keeps crossing shafts apart.
    """
    half = width * halo
    points = np.asarray(points, float) + [0, depth, 0]
    mat, n = material(name)
    along = n("Attribute", {"attribute_name": "along"}).outputs["Fac"]
    across = n("Attribute", {"attribute_name": "across"}).outputs["Fac"]
    gauss = lambda x, size: n.math("POWER", 2.0, n.math("MULTIPLY", n.math("POWER", n.math("DIVIDE", x, size), 2.0), -1.0))
    skirt = n.math("ADD", n.math("MULTIPLY", gauss(across, half * 0.20), 0.13), n.math("MULTIPLY", gauss(across, half * 0.42), 0.030))
    # Haze is never even. Slow drifting density keeps the light in the air.
    at = n("VectorMath", {"operation": "ADD"}, i0=n("NewGeometry").outputs["Position"], i1=n("CombineXYZ", X=n.value(stage.t * -0.012), Y=0.0, Z=n.value(stage.t * 0.006))).outputs[0]
    dust = n("TexNoise", Vector=at, Scale=0.55, Detail=3.0, Roughness=0.55).outputs[0]
    body = n.math("ADD", gauss(across, width), n.math("MULTIPLY", skirt, n.remap(dust, 0.28, 0.72, 0.45, 1.5)))
    level = n.math("MULTIPLY", body, n.remap(n.math("ABSOLUTE", across), half, half * 0.62))
    lead = n.math("SUBTRACT", n.value(reach), along)
    level = n.math("MULTIPLY", n.math("MULTIPLY", level, n.remap(lead, 0.0, 0.03)), n.math("MULTIPLY_ADD", gauss(lead, 0.07), 1.6, 1.0))
    if fade is not None:
        level = n.math("MULTIPLY", level, n.value(fade))
    n.surface(n("AddShader", i0=n("BsdfTransparent"), i1=n("Emission", Color=color, Strength=n.math("MULTIPLY", level, strength))))
    ob = add(name, ribbon(name, points, half), mat=mat)
    ob.visible_shadow = False
    return ob


def build(stage):
    t = stage.t
    stage.close = range(stage.length)
    studio(stage, "night", NIGHT, seen=(0, 0, 0))
    upright = quat("x", 0 * t + radians(90))

    # The glass clears so the light can work inside it.
    veil = 1 - 0.80 * ease.smooth(ease.ramp(t, HIT, HIT + 22)) + 0.5 * ease.smooth(ease.ramp(t, LEAVE, LEAVE + 40))
    middle, z, y, flash = poise(t)
    q = mul(quat("z", np.radians(z)), upright, quat("y", np.radians(y)))
    hero = Pointer(stage, **GLASS, veil=np.clip(veil, 0.2, 1), bead=6 + flash)
    leap = ease.into(ease.ramp(t, 196, 246), 2.4)
    spin = quat("y", leap * 3.0)
    q = mul(q, spin)
    middle = middle + leap[:, None] * np.array([7.0, -70.0, 5.0])
    hero.move(middle + turn(q, (0, TIP * SCALE, 0)), q, 0 * t + SCALE)

    # In from the left, slightly uphill, into the flank of the arrowhead.
    enter = np.array([-1.50, 0, 0.75])
    slope = np.array([1.0, 0, 0.20]) / np.hypot(1, 0.20)
    ray = np.array([enter - slope * s for s in np.linspace(46, 0, 60)])
    gone = 1 - ease.smooth(ease.ramp(t, LEAVE + 6, LEAVE + 40))
    beam("White", ray, 0.075, (1.0, 0.98, 0.95), 7.0, stage, 1.05 * ease.ramp(t, HIT - 6, HIT), gone)

    colors = palette.AGENTS
    leave = np.array([1.35, 0, 0.55])
    for i, c in enumerate(colors):
        u = i / 9
        out = leave + np.array([0.55 * u + 0.10, 0, -1.15 * u])
        angle = np.radians(27 - 52 * u)
        way = np.array([np.cos(angle), 0, np.sin(angle)])
        far = 14.2 + 3.2 * (i % 2) - 2.2 * np.cos(np.pi * (u - 0.5) * 1.1)
        inside = np.array([enter + (out - enter) * s for s in np.linspace(0, 1, 12)])
        outside = np.array([out + way * s for s in np.linspace(0, far + 0.45, 60)])
        start = FAN + 0.7 * i
        go = ease.out(ease.ramp(t, start, start + 40), 3.6)
        fade = (0.42 + 0.58 * (1 - ease.smooth(ease.ramp(t, start + 30, start + 70)))) * gone
        bright = tuple(np.array(c) * 0.94 + 0.03)
        beam(f"In{i}", inside, 0.035, bright, 2.4, stage, 1.05 * ease.ramp(t, HIT, FAN + 3), gone * 0.8, halo=5, depth=0.01 * i)
        beam(f"Out{i}", outside, 0.060, bright, 6.0, stage, go, fade, halo=9, depth=0.01 * i)

        # Each front slows down, turns to face us and is a cursor.
        place = out + way * (far + 0.5)
        ride = out + way * np.outer(go, [1, 1, 1]) * (far + 0.5)
        born = ease.spring(t, start + 5, 34, 0.62) * (t >= start + 5)
        # Then the team peels off past the lens, one after another.
        off = ease.into(ease.ramp(t, LEAVE + 4.0 * ((i * 7) % 10), LEAVE + 4.0 * ((i * 7) % 10) + 62), 2.3)
        drift = np.column_stack([0.14 * ease.drift(t, 80 + i, 170), 0 * t, 0.18 * ease.drift(t, 90 + i, 190)])
        side = np.array([-26 + 5.2 * i if i < 4 else 4 + 4.4 * i, -92, 15 - 3.0 * i])
        tip = ride + drift + off[:, None] * side + np.column_stack([0 * t, 0 * t, 5 * np.sin(np.pi * off)])
        whirl = np.radians(230 * (1 - ease.out(ease.ramp(t, start + 4, start + 46), 2.6)))
        qa = mul(upright, LEAN, quat("y", whirl + np.radians(-14 + 10 * ease.drift(t, 70 + i, 200)) + off * 2.4), quat("x", np.radians(10 * off * 3)))
        agent = Pointer(stage, f"Agent{i}", solid="agent", hue=c, glow=1.15, flow=1.6, clear=0.3, bead=5)
        agent.move(tip, qa, np.maximum(1.18 * born, 1e-3))
        for ob in (agent.shell, agent.core, agent.bead):
            hide(ob, t >= start + 5)

    base = dusk.floor(stage, gloss=0.13, color=(0.002, 0.002, 0.004), haze=(-45, 75))
    base.location.z = -12.5
    wide = ease.bezier(ease.ramp(t, HIT, 74), 0.3, 0.0, 0.2, 1.0)
    late = ease.swing(ease.ramp(t, LEAVE - 20, stage.length + 20))
    look = LOOK + np.column_stack([6.3 * wide - 2.0 * late, 0 * t, -0.75 * wide])
    camera(stage, look, FAR + 27 * wide - 3 * ease.ramp(t, 74, 200) + 8 * late, HIGH + 3.5 * wide, SIDE + 9 * ease.smooth(ease.ramp(t, 0, 230)), lens=80, fstop=0.12, focus=(4, 0, 0))
