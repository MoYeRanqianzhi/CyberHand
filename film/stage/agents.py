"""Four names wait on a page. On every beat one of them gets a hand."""

from kit import *
import pearl

HITS = (15, 45, 75, 105)
COLORS = (2, 5, 6, 8)  # amber, teal, blue, violet
PITCH = 7.6


def build(stage):
    t = stage.t
    stage.close = range(HITS[-1] + 35)
    haze = (0.90, 0.92, 0.985)
    pearl.set_up(stage, 0.5, backdrop=haze)
    names = stage.words("agents")
    top = 1.5 * PITCH
    left = -max(n["width"] for n in names) / 2

    for i, (pack, hit, tone) in enumerate(zip(names, HITS, COLORS)):
        y = top - i * PITCH
        hue = palette.AGENTS[tone]
        size = pack["size"]
        touch = np.array([left + pack["width"] + 0.55, y - 0.1 * size])

        # Asleep the name is the color of the page. Color runs out from
        # the fingertip and leaves ink behind.
        mat, n = material(f"Name{i}")
        at = n("NewGeometry").outputs["Position"]
        d = n("VectorMath", {"operation": "DISTANCE"}, i0=n("VectorMath", {"operation": "MULTIPLY"}, i0=at, i1=(1, 1, 0)), i1=(*touch, 0)).outputs["Value"]
        front = n.value(np.where(t < hit, -2.0, 44 * ease.out(ease.ramp(t, hit, hit + 48), 2.0)))
        behind = n.math("SUBTRACT", front, d)
        on = n.remap(behind, 0.0, 1.2)
        edge = n.math("DIVIDE", n.math("SUBTRACT", behind, 1.6), 2.4)
        edge = n.math("POWER", 2.0, n.math("MULTIPLY", n.math("MULTIPLY", edge, edge), -1.0))
        body = n("BsdfPrincipled", Base_Color=n.blend((0.63, 0.66, 0.76), (0.008, 0.010, 0.020), on), Roughness=0.32, Specular_IOR_Level=0.3)
        n.surface(n("AddShader", i0=body, i1=n("Emission", Color=hue, Strength=n.math("MULTIPLY", n.math("MULTIPLY", edge, on), 1.1))))
        lift = 0.5 * ease.spring(t, hit, 30, 0.45) * (t >= hit)
        for k, g in enumerate(pack["glyphs"]):
            if g["contours"]:
                ob = add(f"Name{i}.{k}", letter(f"agent{i}.{k}", g["contours"], 0.36, 0.045), mat=mat)
                pose(ob, np.column_stack([0 * t + left + g["x"], 0 * t + y + g["y"] - 0.36 * size, 0.19 + lift]))

        # The hand drops in, taps, and stays.
        fall = 1 - ease.bezier(ease.ramp(t, hit - 26, hit), 0.32, 0.0, 0.5, 1.0)
        rise = 1.5 * ease.spring(t, hit + 5, 42, 0.6) * (t >= hit + 5)
        tip = np.column_stack([touch[0] + 9 * fall, touch[1] - 3 * fall, 0.75 + 17 * fall**1.4 + rise + 0.08 * ease.drift(t, 800 + i, 170)])
        press = ease.bell((t - hit - 1) / 7)
        q = mul(LEAN, quat("x", np.radians(9 - 13 * press)), quat("y", np.radians(-13 + 4 * ease.drift(t, 810 + i, 190) - 50 * fall)))
        hand = Pointer(stage, f"Hand{i}", solid="agent", hue=hue, glow=1.05, flow=1.8, clear=0.3, bead=5 + 14 * press)
        hand.move(tip, q, 0 * t + 1.75)
        for ob in (hand.shell, hand.core, hand.bead):
            hide(ob, t >= hit - 26)
        hand.shell.visible_shadow = False
        lamp = bpy.data.lights.new(f"Pool{i}", "POINT")
        lamp.color, lamp.shadow_soft_size = tuple(np.clip(np.array(hue) * 0.92 + 0.04, 0, 1)), 0.7
        bake(lamp, "energy", 150.0 * ease.ramp(t, hit - 14, hit))
        glow = add(f"Pool{i}", lamp)
        pose(glow, tip + turn(q, (0, -TIP * 1.75, 0)) + [0, 0, -0.6])
        glow.visible_camera = glow.visible_glossy = glow.visible_transmission = False

    rings = [((left + p["width"] + 0.55, top - i * PITCH - 0.1 * p["size"]), h, 5.0) for i, (p, h) in enumerate(zip(names, HITS))]
    pearl.floor(stage, rings=rings, fade=(40, 130), spec=0.08, paper=(0.80, 0.82, 0.90), blush=(0.84, 0.79, 0.90), backdrop=haze)

    # Down the list with the beat, then back to make room for the headline.
    look = ease.flow(t, [(-1, (0.5, top - 0.2, 0.5)), (HITS[1], (1.0, top - PITCH, 0.5)), (HITS[3], (0.0, top - 2.7 * PITCH, 0.5)), (172, (-11.8, -1.2, 0.0)), (stage.length + 30, (-12.2, -1.2, 0.0))])
    camera(stage, look,
           distance=ease.flow(t, [(-1, 60), (HITS[1], 63), (HITS[3], 70), (172, 141), (stage.length + 30, 136)]),
           elevation=ease.flow(t, [(-1, 40), (HITS[3], 45), (172, 60), (stage.length + 30, 62)]),
           azimuth=ease.flow(t, [(-1, -20), (HITS[3], -11), (172, 2), (stage.length + 30, 4)]),
           lens=80, fstop=0.16, focus=look)
