"""A hand writes one instruction in light. The light folds into a single
block of glass, and everything the film has shown so far fits inside."""

from kit import *
import dusk
from desk import card
from keys import ink, keycap, legend

FOLD = 181  # the line is drawn into one point
BLOCK = 195
ARRIVE = {"screen": 210, "key": 225, "paint": 240, "slides": 255, "crew": 285}
SEAL = 315
HOME = np.array([0.0, 0.0, 6.6])
SIDE, DEEP = 9.0, 3.6
LINE = 4.2  # height of the writing over the floor


def build(stage):
    t = stage.t
    studio(stage, "night", 0.9, seen=(0, 0, 0))
    stage.close = range(BLOCK - 5, stage.length)
    points, when, count = stage.cue("points"), stage.cue("when"), stage.cue("count")
    cuts = np.concatenate([[0], np.cumsum(count)])
    strokes = [(points[a:b], when[a:b]) for a, b in zip(cuts, cuts[1:]) if b - a > 1]
    upright = [np.column_stack([p[:, 0], 0 * p[:, 0], p[:, 1]]) for p, _ in strokes]

    # --- the line -----------------------------------------------------------
    # Every point remembers the frame on which the pen passed over it.
    fold = ease.into(ease.ramp(t, FOLD - 14, BLOCK), 2.6)
    wide = np.ptp(points[:, 0])
    line = add("Line")
    pose(line, np.array([0, 0, LINE]) * (1 - fold[:, None]) + HOME * fold[:, None], scale=np.column_stack([np.maximum(1 - fold, 1e-3), 0 * t + 1, 1 - 0.8 * fold]))

    mat, n = material("Wire")
    age = n.math("SUBTRACT", n.value(t.astype(float)), n("Attribute", {"attribute_name": "when"}).outputs["Fac"])
    x = n("SeparateXYZ", Vector=n("TexCoord").outputs["Object"]).outputs["X"]
    hue = n.ramp(n.remap(x, -wide / 2, wide / 2, smooth=False), palette.STOPS)
    # Fresh light is white and cools down to its color. The glow around it
    # is the lens at work, see film/grade.py.
    hot = n.math("POWER", 2.0, n.math("DIVIDE", n.math("MAXIMUM", age, 0.0), -6.0))
    color = n.blend(hue, (1, 1, 1), n.math("MULTIPLY_ADD", hot, 0.80, 0.07))
    level = n.math("MULTIPLY", n.math("MULTIPLY_ADD", hot, 3.4, 1.0), n.value(2.4 * (1 + 5 * fold)))
    n.surface(n("MixShader", Fac=n.math("GREATER_THAN", age, 0.0), i1=n("BsdfTransparent"), i2=n("Emission", Color=color, Strength=level)))
    thick, sides = 0.062, 12
    wire = add("Wire", bundle("wire", [tube(f"w{i}", p, thick, sides, caps=4) for i, p in enumerate(upright)], when=[np.repeat(np.pad(w, 4, mode="edge"), sides) for _, w in strokes]), line, mat)
    wire.visible_shadow = False
    hide(wire, t < BLOCK)

    # --- the pen ------------------------------------------------------------
    order = np.argsort(when, kind="stable")
    pen = np.column_stack([np.interp(t, when[order], points[order, k]) for k in (0, 1)])
    hop = np.zeros(len(t))
    for (_, a), (_, b) in zip(strokes, strokes[1:]):
        if b[0] > a[-1] + 0.05:
            hop = np.maximum(hop, np.sin(np.pi * ease.ramp(t, a[-1], b[0])) * min(0.25 + 0.12 * (b[0] - a[-1]), 0.7))
    last = float(when.max())
    off = ease.swing(ease.ramp(t, last + 4, BLOCK + 8))
    rest = np.array([SIDE / 2 - 0.1, -DEEP / 2 - 0.5, HOME[2] + 0.7])
    tip = np.column_stack([pen[:, 0], -0.12 - hop, LINE + pen[:, 1]])
    wait = np.array([8.4, -4.5, HOME[2] + 3.0])
    go = ease.swing(ease.ramp(t, SEAL - 34, SEAL - 1))[:, None]
    back = ease.swing(ease.ramp(t, SEAL + 3, SEAL + 40))[:, None]
    goal = wait * (1 - go) + rest * go + np.array([0.7, -0.9, -0.2]) * back
    tip = tip * (1 - off[:, None]) + goal * off[:, None] + np.column_stack([0 * t, 0 * t, 0.10 * ease.drift(t, 701, 180) * off])
    v = np.gradient(tip, axis=0)
    calm = np.convolve(np.pad(v[:, 0], 6, mode="edge"), np.ones(13) / 13, "valid")
    q = mul(quat("z", np.radians(-10 - 8 * off)), quat("x", np.radians(66 + 6 * off)), quat("y", np.radians(np.clip(calm * 26, -20, 20))), LEAN, quat("y", np.radians(-15 + 4 * ease.drift(t, 702, 160))))
    hero = Pointer(stage, flow=2.2, clear=0.46, bead=9 + 16 * ease.bell((t - SEAL) / 5))
    hero.move(tip, q, 1.55 + 0.75 * off)

    # --- the block ------------------------------------------------------------
    shown = t >= BLOCK - 2
    pop = ease.spring(t, BLOCK - 2, 34, 0.55) * shown
    knock = sum(0.055 * np.exp(-np.maximum(t - f, 0) / 8) * np.sin(np.maximum(t - f, 0) * 0.42) for f in ARRIVE.values())
    press = 0.10 * ease.bell((t - SEAL - 2) / 5)
    turn_ = np.radians(-24 + 40 * ease.smooth(ease.ramp(t, BLOCK, stage.length + 40)))
    whole = add("Block")
    pose(whole, HOME + np.column_stack([0 * t, 0 * t, 0.12 * ease.drift(t, 703, 200)]), mul(quat("z", turn_), quat("x", np.radians(90 - 5 * ease.drift(t, 704, 240)))), np.maximum(pop * (1 + knock - press), 1e-3))
    mat, n = material("Glass")
    n.surface(crystal(n, abbe=14, tint=(0.90, 0.97, 1.0)))
    glass = add("Glass", slab("Glass", SIDE, SIDE, DEEP, 2.5, bevel=0.95, steps=14, segments=40), whole, mat)
    # Lamps have to reach what is inside.
    glass.visible_shadow = glass.visible_diffuse = False
    hide(glass, shown)

    # A glow in its middle grows with every arrival.
    level = 0.5 + sum(0.55 * ease.smooth(ease.ramp(t, f, f + 10)) + 3.0 * ease.bell((t - f - 1) / 5) for f in ARRIVE.values()) + 9 * ease.bell((t - BLOCK) / 5) + 5 * ease.bell((t - SEAL - 1) / 7)
    lamp = bpy.data.lights.new("Heart", "POINT")
    lamp.color, lamp.shadow_soft_size = (0.55, 0.75, 1.0), 0.6
    # Weak enough to leave the small type on the white cards readable.
    bake(lamp, "energy", 20 * level * shown)
    heart = add("Heart", lamp, whole, loc=(0, 0, 0.6))
    heart.visible_camera = heart.visible_transmission = heart.visible_glossy = False
    sheet, n = material("Sheet")
    uv = n("SeparateXYZ", Vector=n("TexCoord").outputs["Generated"])
    d = n("VectorMath", {"operation": "LENGTH"}, i0=n("TexCoord").outputs["Object"]).outputs["Value"]
    hue = n.ramp(n.math("SUBTRACT", 1.0, uv.outputs["Y"]), palette.STOPS)
    n.surface(n("AddShader", i0=n("BsdfTransparent"), i1=n("Emission", Color=hue, Strength=n.math("MULTIPLY", n.remap(d, 4.1, 0.4), n.value(0.13 * level)))))
    aura = add("Aura", slab("aura", SIDE - 1.6, SIDE - 1.6, 0.02, 1.8, bevel=0.005), whole, sheet, loc=(0, 0, -1.0))
    aura.visible_shadow = False
    hide(aura, shown)

    # --- what goes in -----------------------------------------------------------
    art = CACHE / "art" / f"office-{stage.lang}"

    def fly(ob, name, seat, small, big, start, spin, lead=34):
        """From somewhere off stage to its seat inside the glass."""
        f = ARRIVE[name]
        s = ease.bezier(ease.ramp(t, f - lead, f), 0.45, 0.05, 0.35, 1.0)
        settle = ease.spring(t, f - 3, 26, 0.5)
        at = np.asarray(start, float) * (1 - s[:, None]) + np.asarray(seat, float) * s[:, None]
        at[:, 1] += 2.4 * np.sin(np.pi * s)
        breathe = 0.06 * ease.drift(t, 710 + f, 210)
        size = big * (1 - s) ** 1.6 + small * (0.75 * s + 0.25 * settle)
        pose(ob, at + np.column_stack([0 * t, breathe, 0 * t]), mul(quat("y", np.radians(spin[1]) * (1 - s)), quat("x", np.radians(spin[0]) * (1 - s)), quat("z", np.radians(spin[2]) * (1 - s))), size)
        for part in (ob, *ob.children_recursive):
            if part.type == "MESH":
                hide(part, t >= f - lead)

    def tablet(name, w, h, path, seat, small, start, spin):
        ob = add(name, slab(name, w, h, 0.9, 1.6, bevel=0.2, segments=20), mat=card(name, path, rough=0.5, gloss=0.05, glow=0.72))
        ob.parent = whole
        fly(ob, name, seat, small, 0.42, start, spin)

    tablet("screen", 36, 22.4, art / "plan" / "0470.jpg", (-0.75, 1.75, -0.55), 0.118, (-26, 7, 9), (30, 70, -20))
    tablet("paint", 28, 28, CACHE / "art" / "craft" / "paint.png", (-1.75, -1.72, 0.0), 0.098, (-20, -16, 12), (-50, 40, 30))
    tablet("slides", 32, 21, art / "slides" / "0470.jpg", (1.42, -0.32, -0.25), 0.100, (24, 12, 7), (40, -60, 24))
    key = add("key")
    key.parent = whole
    cap = add("KeyCap", keycap("craftkey", w=1.9), key, paint("KeyCap", (0.90, 0.91, 0.97), rough=0.4, spec=0.2, emit=0.5))
    cap.location = (0, 0, -0.45)
    # This cap is narrower than the one in "esc", so its dish climbs sooner.
    # The type has to float a little higher or both ends sink into the key.
    legend(cap, "craftesc", stage.words("office")["esc"], (0, 0, 0.938), ink(stage, "CraftInk", (0.03, 0.03, 0.07), (0.30, 0.62, 1.0), 0 * t + 0.0))
    fly(key, "key", (2.35, 1.80, 0.35), 0.86, 3.4, (22, -10, 14), (-40, -80, 30))
    # The crew files in last and lines up in two rows of five.
    for i, hue in enumerate(palette.AGENTS):
        f = ARRIVE["crew"] - 14 + 3 * i
        s = ease.bezier(ease.ramp(t, f - 30, f), 0.45, 0.05, 0.35, 1.0)
        seat = np.array([0.02 + 0.70 * (i % 5), -1.78 - 0.92 * (i // 5), 0.75])
        a = np.radians(90 - 36 * i)
        far = np.array([20 * np.cos(a), 13 * np.sin(a), 9 + 3 * (i % 3)])
        at = far * (1 - s[:, None]) + seat * s[:, None]
        at[:, 2] += 0.05 * ease.drift(t, 720 + i, 190)
        small = Pointer(stage, f"Crew{i}", solid="agent", hue=hue, glow=1.3, flow=1.4, clear=0.2)
        small.root.parent = whole
        small.move(at, mul(quat("z", 2.6 * (1 - s)), LEAN, quat("y", np.radians(200) * (1 - s))), 0.29 * s + 1.0 * (1 - s))
        for ob in (small.shell, small.core):
            hide(ob, t >= f - 30)

    dusk.floor(stage, gloss=0.11, color=(0.003, 0.003, 0.006), haze=(-10, 80))

    # --- the lens ---------------------------------------------------------------
    # Ride along with the pen, then fall back far enough to read the line.
    fine = np.arange(-40, stage.length + 2)
    ride = np.interp(fine, when[order], points[order, 0])
    x, v_, smooth = ride[0], 0.0, []
    for goal_ in ride:
        v_ += 0.018 * (goal_ - x) - 0.27 * v_
        x += v_
        smooth.append(x)
    ride = np.interp(t, fine, smooth)
    pull = ease.bezier(ease.ramp(t, last - 34, FOLD - 6), 0.45, 0.0, 0.18, 1.0)
    dive = ease.bezier(ease.ramp(t, FOLD - 8, BLOCK + 26), 0.5, 0.0, 0.16, 1.0)
    u = ease.ramp(t, BLOCK, stage.length)
    look = np.column_stack([ride + 1.6, 0 * t, 0 * t + LINE + 0.70]) * (1 - pull[:, None]) + np.array([0, 0, LINE - 1.4]) * pull[:, None]
    look = look * (1 - dive[:, None]) + (HOME + [1.0, 0, -1.8]) * dive[:, None]
    camera(stage, look,
           distance=(38 * (1 - pull) + 128 * pull) * (1 - dive) + (63 - 6 * ease.smooth(u)) * dive,
           elevation=(7 + 2 * ease.ramp(t, 0, last)) * (1 - pull) + 3.5 * pull * (1 - dive) + 7 * dive,
           azimuth=(16 - 9 * ease.ramp(t, 0, last)) * (1 - pull) * (1 - dive) + (-7 + 10 * u) * dive,
           lens=80, fstop=0.16, focus=np.column_stack([ride, 0 * t, 0 * t + LINE]) * (1 - dive[:, None]) + (HOME + [0, -DEEP / 2, 0]) * dive[:, None])
