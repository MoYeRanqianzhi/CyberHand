"""It sees a full screen in one sweep, then takes the interface apart and
calls every control by its name."""

from kit import *
import pearl
from desk import Planner, ring
from prep.tour import LABELS, NAMES, TOUR, visits

SWEEP = (30, 66)

def build(stage):
    t = stage.t
    haze = (0.62, 0.70, 0.93)
    pearl.set_up(stage, 0.5, backdrop=haze)
    front = np.interp(t, [SWEEP[0], SWEEP[1]], [-21.5, 27.0])
    scan = np.where(t < SWEEP[1] + 14, front, 60.0)
    desk = Planner(stage, scan)

    # A first ripple follows the light, a deeper one takes things apart.
    open_ = ease.swing(ease.ramp(t, NAMES - 46, NAMES + 34))
    close = ease.swing(ease.ramp(t, 428, 474))
    heights = {}
    for seed, (key, p) in enumerate(desk.parts.items()):
        if key == "window":
            continue
        passed = np.interp(p["at"][0], [-21.5, 27.0], SWEEP)
        hop = ease.spring(t, passed, 40, 0.42) * 0.34 * (p["lift"] > 0)
        breath = 0.05 * open_ * ease.drift(t, seed, 200)
        up = (hop * (1 - open_) + (0.45 + 1.72 * p["lift"]) * open_ + breath) * (1 - close)
        heights[key] = np.where(t < passed, 0, up) if p["lift"] else 0 * t
    desk.lift(heights)

    when = visits()
    for key in TOUR:
        p = desk.parts[key]
        w, h, r = p["w"] * UNIT, p["h"] * UNIT, p["r"] * UNIT
        on = ease.smooth(ease.ramp(t, when[key], when[key] + 8)) * (1 - ease.smooth(ease.ramp(t, 414, 430)))
        mat, n = material(f"Ring.{key}")
        x = n("SeparateXYZ", Vector=n("TexCoord").outputs["Generated"]).outputs["X"]
        n.surface(n("MixShader", Fac=n.value(on), i1=n("BsdfTransparent"),
                    i2=n("Emission", Color=n.ramp(x, palette.STOPS), Strength=1.6)))
        line = add(f"Ring.{key}", ring(f"ring.{key}", w, h, r), desk.root, mat)
        line.visible_shadow = False
        grow = 1 + 0.10 * (1 - ease.out(ease.ramp(t, when[key], when[key] + 16)))
        n_ = len(t)
        pose(line, np.column_stack([np.full(n_, p["at"][0]), np.full(n_, p["at"][1]), p["rest"] + heights[key] + 0.1]), scale=grow)

    # The curtain: a sheet of light standing on the scanning line.
    mat, n = material("Curtain")
    xyz = n("SeparateXYZ", Vector=n("TexCoord").outputs["Generated"])
    fall = n.math("POWER", n.math("SUBTRACT", 1.0, xyz.outputs["Z"]), 2.6)
    edge = n.math("MULTIPLY", n.remap(xyz.outputs["Y"], 0.0, 0.16), n.remap(xyz.outputs["Y"], 1.0, 0.84))
    hue = n.ramp(xyz.outputs["Y"], palette.STOPS)
    veil = n.math("MULTIPLY", n.math("MULTIPLY", fall, edge), 0.62)
    n.surface(n("MixShader", Fac=veil, i1=n("BsdfTransparent"), i2=n("Emission", Color=hue, Strength=1.5)))
    sheet = add("Curtain", mesh("Curtain", [(0, -14, 0), (0, 14, 0), (0, 14, 7), (0, -14, 7)], [(0, 1, 2, 3)]), mat=mat)
    sheet.visible_shadow = False
    pose(sheet, np.column_stack([scan, 0 * t, 0 * t + 0.02]))
    hide(sheet, (t >= SWEEP[0] - 1) & (t <= SWEEP[1] + 1))

    # The pointer watches the sweep from the left, then tours the controls.
    spot = lambda key, dx=0.28, dy=0.1: np.array([
        desk.parts[key]["at"][0] + dx * desk.parts[key]["w"] * UNIT, desk.parts[key]["at"][1] + dy * desk.parts[key]["h"] * UNIT, 0])
    above = lambda key: np.interp(when[key], t, heights[key]) + 0.9 + 0.42
    path = [(-1, (-25.0, 5.0, 6.0)), (26, (-19.6, 3.4, 4.4)), (150, (-18.4, 2.6, 4.2)), (NAMES - 30, (-12.0, 6.0, 6.4))]
    path += [(when[k] + 3, spot(k) + [0, 0, above(k) + 0.55]) for k in TOUR]
    # It waits over the last button and comes down together with it.
    last = spot("send")
    over = lambda f: np.interp(f, t, heights["send"]) + 0.9 + 0.42
    path += [(f, last + [dx, dy, over(f) + dz]) for f, dx, dy, dz in ((402, 0.1, -0.05, 0.6), (428, 0.2, -0.1, 0.7), (452, 0.3, -0.2, 0.9))]
    path += [(stage.length + 4, last + [0.1, 0.0, 2.6])]
    tip = ease.flow(t, path) + np.column_stack([0 * t, 0 * t, 0.10 * ease.drift(t, 21, 160)])
    v = np.gradient(tip, axis=0)
    q = mul(quat("y", np.radians(np.clip(v[:, 0] * 46, -26, 26))), quat("x", np.radians(np.clip(-v[:, 1] * 46, -22, 22))),
            LEAN, quat("x", np.radians(16)), quat("y", np.radians(-12)))
    flash = 11 * ease.bell((t - SWEEP[0]) / 7)
    for f in when.values():
        flash = flash + 7 * ease.bell((t - f) / 4)
    hero = Pointer(stage, flow=1.6, clear=0.46, scale=1.35, bead=4 + flash)

    def under(x, y):
        """Height of the highest card below a point, or of the board."""
        z = np.full(x.shape, 0.9 + desk.BASE)
        for key, lift in heights.items():
            p = desk.parts[key]
            on = (abs(x - p["at"][0]) < p["w"] * UNIT / 2 + 0.2) & (abs(y - p["at"][1]) < p["h"] * UNIT / 2 + 0.2)
            z = np.where(on, np.maximum(z, 0.9 + p["rest"] + 0.13 + lift[:, None]), z)
        return z

    pearl.floor(stage, fade=(30, 110), spec=0.1, paper=pearl.MIST, blush=(0.66, 0.55, 0.90), backdrop=haze)
    # The board leaves room above and to its right for the names.
    look = ease.flow(t, [(-1, (0.3, 3.7, 0.0)), (190, (0.4, 3.5, 0.4)), (300, (3.6, 4.6, 1.4)), (412, (4.4, 4.4, 1.6)), (stage.length + 26, (*(last[:2] + [0.2, -0.3]), 1.6))])
    high = ease.flow(t, [(-1, 58), (190, 55), (300, 44), (412, 41), (stage.length + 26, 40)])
    side = ease.flow(t, [(-1, 8), (190, 2), (300, -12), (412, -19), (stage.length + 26, -18)])
    hero.move(hero.clear(tip, q, under, 0.12, sight=(high, side)), q)
    camera(stage, look, ease.flow(t, [(-1, 134), (190, 128), (300, 121), (412, 114), (stage.length + 26, 30)]), high, side,
           lens=80, fstop=0.16, focus=look * [1, 0, 1])
    stage.anchors = {k: (desk.objects[k], (u * desk.parts[k]["w"] * UNIT, v * desk.parts[k]["h"] * UNIT, 0.13)) for k, ((u, v), _, _) in LABELS.items()}
