"""The word is a button. One press turns it on."""

from kit import *
import pearl

HIT = 30


def build(stage):
    t = stage.t
    haze = (0.50, 0.82, 0.96)
    pearl.set_up(stage, 0.5, backdrop=haze)
    word = stage.words("verbs")["click"]
    w, h, deep = word["width"] + 4.6, 8.0, 1.5

    # Down with the finger, back on its own spring.
    down = ease.out(ease.ramp(t, HIT - 1, HIT + 3), 2) - ease.spring(t, HIT + 9, 20, 0.42) * (t >= HIT + 9)
    travel = 0.95 * down
    spread = np.where(t < HIT, -1.0, 24 * ease.out(ease.ramp(t, HIT, HIT + 42), 2.2))
    # The finger lands on the free end of the button, past the full stop.
    ends = [word["glyphs"][-1]["x"] + p[0][0] - word["width"] / 2 for q in word["glyphs"][-1]["contours"] for p in q]
    press = np.array([max(w * 0.30, max(ends) + 0.5), -1.1])

    tray, n = material("Tray")
    n.surface(n("BsdfPrincipled", Base_Color=(0.93, 0.95, 0.98), Roughness=0.4, Specular_IOR_Level=0.2))
    rim = add("Tray", slab("Tray", w + 1.5, h + 1.5, 0.7, 3.35, bevel=0.3, steps=10, segments=32), mat=tray, loc=(0, 0, 0.35))

    def lit(name, off, on):
        """Color runs outward from the fingertip across whatever it covers."""
        mat, n = material(name)
        at = n("NewGeometry").outputs["Position"]
        d = n("VectorMath", {"operation": "DISTANCE"}, i0=n("VectorMath", {"operation": "MULTIPLY"}, i0=at, i1=(1, 1, 0)), i1=(*press, 0)).outputs["Value"]
        reach = n.value(spread)
        inside = n.remap(n.math("SUBTRACT", reach, d), 0.0, 1.6)
        edge = n.math("DIVIDE", n.math("SUBTRACT", n.math("SUBTRACT", reach, d), 0.5), 0.9)
        edge = n.math("POWER", 2.0, n.math("MULTIPLY", n.math("MULTIPLY", edge, edge), -1.0))
        x = n("SeparateXYZ", Vector=at).outputs["X"]
        color = on(n, x)
        body = n("BsdfPrincipled", Base_Color=n.blend(off, color, inside), Roughness=0.28, Specular_IOR_Level=0.35, Coat_Weight=0.25, Coat_Roughness=0.05)
        n.set(body, "Emission_Color", color)
        n.set(body, "Emission_Strength", n.math("MULTIPLY", inside, 0.42))
        n.surface(n("AddShader", i0=body, i1=n("Emission", Color=(0.75, 0.97, 1.0), Strength=n.math("MULTIPLY", edge, 2.2))))
        return mat

    cap = add("Cap", slab("Cap", w, h, deep, 2.7, bevel=0.42, steps=12, segments=32),
              mat=lit("Cap", (0.95, 0.96, 0.985), lambda n, x: n.ramp(n.remap(x, -w / 2, w / 2, smooth=False), [(0, (0.0, 0.70, 0.95)), (0.5, (0.02, 0.17, 1.0)), (1, (0.36, 0.13, 1.0))])))
    top = 0.95
    pose(cap, np.column_stack([0 * t, 0 * t, top + deep / 2 - travel]))
    ink = lit("Ink", (0.006, 0.007, 0.012), lambda n, x: (1.0, 1.0, 1.0))
    size = word["size"]
    for i, g in enumerate(word["glyphs"]):
        ob = add(f"Glyph{i}", letter(f"click{i}", g["contours"], 0.10, 0.03), mat=ink)
        pose(ob, np.column_stack([0 * t + g["x"] - word["width"] / 2, 0 * t + g["y"] - 0.36 * size, top + deep + 0.02 - travel]))

    surface = top + deep - travel
    hover = 3.4 * (1 - ease.swing(ease.ramp(t, 2, HIT - 1))) + 1.6 * ease.swing(ease.ramp(t, HIT + 8, HIT + 60))
    gone = 1 - ease.out(ease.ramp(t, -14, HIT - 6), 2.4)
    tip = np.column_stack([press[0] + 9.0 * gone + 0.5 * ease.swing(ease.ramp(t, HIT + 10, 118)), press[1] + 3.0 * gone - 0.6 * ease.swing(ease.ramp(t, HIT + 10, 118)), surface + 0.42 + hover])
    # The tip goes down first. The tail stays clear of the button.
    lean = 13 - 16 * ease.bell((t - HIT - 2) / 12.0)
    q = mul(LEAN, quat("x", np.radians(lean)), quat("y", np.radians(-14 + 4 * ease.drift(t, 31, 160))))
    hero = Pointer(stage, flow=1.8, clear=0.46, scale=2.1, bead=4 + 16 * ease.bell((t - HIT - 1) / 5))
    # The tail reaches past the button, where there is nothing to run into.
    over = lambda x, y: np.where((abs(x) < w / 2) & (abs(y) < h / 2), surface[:, None], 0.7)
    u = ease.ramp(t, 0, stage.length)
    high, side = 47 - 4 * u, -15 + 9 * u
    hero.move(hero.clear(tip, q, over, 0.03, sight=(high, side)), q)

    pearl.floor(stage, rings=[(tuple(press), HIT + 2)], fade=(26, 90), spec=0.1, paper=(0.30, 0.66, 0.86), blush=(0.36, 0.50, 0.90), backdrop=haze)
    kick = ease.bell((t - HIT - 2) / 3.5)
    # Button and pointer together fill the same share of the picture.
    left, right = -w / 2 - 0.75, press[0] + 4.1
    camera(stage, (0.1 + (left + right) / 2, -0.2, 0.9), (47.5 - 3.5 * ease.smooth(u)) * max(1, (right - left) / 16.6) - 0.5 * kick, high, side, lens=80, fstop=0.2, focus=np.column_stack([0 * t + 1, 0 * t - 1, surface]))
