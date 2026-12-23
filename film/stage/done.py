"""Time runs again, faster than before, until ten hands are one and six
windows are a single finished card."""

from kit import *
import pearl
from keys import legend
from office import CENTER, Office

PACK = (62, 120)
MERGE = (70, 122)
LAND = 120


def build(stage):
    t = stage.t
    cue = stage.words("office")
    head, foot = cue["done"], cue["sum"]

    # The card is as wide as its words need.
    disc, pad = 5.4, 3.4
    wide = pad + disc + 2.2 + max(head["width"], foot["width"]) + pad + 1.0
    tall = 11.6
    pop = ease.spring(t, LAND - 2, 40, 0.56) * (t >= LAND - 2)
    root = add("Result")
    root.rotation_mode = "QUATERNION"
    float_ = 0.14 * ease.drift(t, 610, 220)
    tip_over = np.radians(26) * (1 - ease.out(ease.ramp(t, LAND - 2, LAND + 44), 3))
    pose(root, np.column_stack([0 * t, 0 * t, CENTER[2] - 0.6 + float_]), quat("x", -tip_over), np.maximum(pop, 1e-3))
    body = add("Card", slab("Card", wide, tall, 0.9, 3.0, bevel=0.16, steps=10, segments=32), root, paint("Card", (0.93, 0.94, 0.965), rough=0.36, spec=0.16))
    hide(body, t >= LAND - 2)

    top = 0.45
    left = -wide / 2 + pad + disc / 2
    mat, n = material("Seal")
    xy = n("SeparateXYZ", Vector=n("TexCoord").outputs["Generated"])
    hue = n.ramp(n.math("ADD", n.math("MULTIPLY", xy.outputs["X"], 0.5), n.math("MULTIPLY", n.math("SUBTRACT", 1.0, xy.outputs["Y"]), 0.5)), palette.STOPS)
    n.surface(n("BsdfPrincipled", Base_Color=hue, Roughness=0.24, Specular_IOR_Level=0.4, Coat_Weight=0.4, Coat_Roughness=0.05, Emission_Color=hue, Emission_Strength=0.42))
    seal = add("Seal", slab("Seal", disc, disc, 0.5, disc / 2, bevel=0.16, steps=8, segments=40), root, mat)
    stamp = ease.spring(t, LAND + 6, 26, 0.5) * (t >= LAND + 6)
    pose(seal, np.column_stack([0 * t + left, 0 * t, 0 * t + top + 0.12]), scale=np.maximum(stamp, 1e-3))

    # The tick draws itself on the next beat.
    line = np.array([(-1.18, 0.02), (-0.36, -0.82), (1.24, 0.90)])
    path = np.vstack([np.linspace(line[0], line[1], 14)[:-1], np.linspace(line[1], line[2], 26)])
    mat, n = material("Tick")
    along = n("Attribute", {"attribute_name": "along"}).outputs["Fac"]
    on = n.math("LESS_THAN", along, n.value(1.02 * ease.out(ease.ramp(t, LAND + 14, LAND + 32), 2.4) - 0.01))
    n.surface(n("MixShader", Fac=on, i1=n("BsdfTransparent"), i2=n("Emission", Color=(1, 1, 1), Strength=1.05)))
    tick = add("Tick", tube("Tick", np.column_stack([path, np.zeros(len(path))]), 0.27, 16), seal, mat)
    tick.location, tick.visible_shadow = (0, 0, 0.42), False

    x = left + disc / 2 + 2.2
    ink = paint("Head", (0.010, 0.012, 0.022), rough=0.5, spec=0.2)
    soft = paint("Foot", (0.16, 0.19, 0.29), rough=0.6, spec=0.1)
    legend(root, "head", head, (x + head["width"] / 2, 1.62, top + 0.01), ink, depth=0.05)
    legend(root, "foot", foot, (x + foot["width"] / 2, -2.50, top + 0.01), soft, depth=0.02)

    # Ten hands went in. The one that comes out is the one we know.
    corner = np.array([wide / 2 - 1.4, -tall / 2 + 1.5, CENTER[2] + 1.6])
    s = ease.glide(ease.ramp(t, LAND, LAND + 40))
    lift = np.sin(np.pi * s) * 7.0
    tip = np.array([0, 0, CENTER[2] + 3]) * (1 - s[:, None]) + corner * s[:, None] + np.column_stack([0 * t, 0 * t, lift + float_])
    whirl = np.radians(300) * (1 - ease.out(ease.ramp(t, LAND, LAND + 54), 3))
    q = mul(quat("z", whirl), LEAN, quat("x", np.radians(10)), quat("y", np.radians(-13 + 3 * ease.drift(t, 611, 170))))
    hero = Pointer(stage, flow=2.0, clear=0.46, bead=5 + 22 * ease.bell((t - LAND - 2) / 8))
    hero.move(tip, q, np.maximum(2.2 * ease.spring(t, LAND - 2, 30, 0.6) * (t >= LAND - 2), 1e-3))
    for ob in (hero.shell, hero.core, hero.bead):
        hide(ob, t >= LAND - 2)

    spill = tip[:, :2] + [2.6, -5.6]
    light = caustics(stage, "hero", hero.shell, pearl.SUN, 2.55, spill, 7.5)
    hush = 1 - ease.smooth(ease.ramp(t, 0, 26))
    Office(stage, mood=hush, lights=[dict(light, gain=1.7 * ease.ramp(t, LAND, LAND + 12))], pack=PACK, merge=MERGE,
           rings=[((0.0, 0.0), LAND, 46.0, 84, 1.3), ((0.0, 0.0), LAND + 9, 30.0, 84, 0.8)])

    # A longer sentence makes a wider card and asks for a step back.
    back = max(1.0, (wide + 9) / 46)
    look = ease.flow(t, [(-1, (-0.5, -1.0, 1.0)), (60, (-0.3, -0.6, 2.0)), (LAND, (0.0, -0.3, 3.2)), (stage.length + 30, (0.5, -0.6, 3.2))])
    camera(stage, look,
           distance=ease.flow(t, [(-1, 134), (60, 122), (LAND, 78 * back), (170, 68 * back), (stage.length + 30, 63 * back)]),
           elevation=ease.flow(t, [(-1, 58), (60, 58), (LAND, 54), (stage.length + 30, 47)]),
           azimuth=ease.flow(t, [(-1, 4), (60, 3), (LAND, -4), (stage.length + 30, -13)]),
           lens=45, fstop=0.16, focus=look)
