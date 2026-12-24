"""The blue hour: a polished floor under a slow aurora."""

from kit import *


def aurora(n, stage, u, v, level, speed=1.0):
    """Sheets of color that fold over each other, warm low and blue high."""
    time = n.value(stage.t * 0.0016 * speed)
    at = n("CombineXYZ", X=n.math("MULTIPLY", u, 1.7), Y=n.math("MULTIPLY", v, 0.8), Z=time).outputs[0]
    fold = n("TexNoise", Vector=at, Scale=1.15, Detail=1.6, Roughness=0.42).outputs[0]
    bend = n("TexNoise", Vector=n("VectorMath", {"operation": "MULTIPLY_ADD"}, i0=at, i1=(1.4, 0.5, 1.0), i2=(7.3, 1.1, 2.0)).outputs[0], Scale=1.7, Detail=0.0).outputs[0]
    h = n.math("ADD", v, n.math("MULTIPLY_ADD", fold, 0.95, -0.475))
    base = n.ramp(h, [(0.0, (1.0, 0.40, 0.34)), (0.13, (0.96, 0.22, 0.50)), (0.27, (0.46, 0.10, 0.90)), (0.42, (0.06, 0.13, 0.90)), (0.60, (0.012, 0.06, 0.44)), (1.0, (0.002, 0.006, 0.06))])
    line = n.math("SINE", n.math("ADD", n.math("MULTIPLY", h, 9.5), n.math("MULTIPLY", bend, 7.0)))
    silk = n.math("POWER", n.math("MAXIMUM", line, 0.0), 26.0)
    shine = n("Mix", {"data_type": "RGBA", "blend_type": "ADD"}, i0=n.math("MULTIPLY", silk, 0.30), i6=base, i7=(0.30, 0.72, 1.0)).outputs[2]
    return n("Emission", Color=shine, Strength=level)


def set_up(stage, level, distance=95.0, size=(230.0, 54.0), rise=-5.0, then=None):
    """`level` dims the whole evening, one value per frame. `then` hands over
    to the light of another set, see `studio`."""
    studio(stage, "dusk", 0.75 * np.asarray(level) + 0.10, then=then)
    mat, n = material("Aurora", lamp=True)
    uv = n("SeparateXYZ", Vector=n("TexCoord").outputs["Generated"])
    sky = aurora(n, stage, uv.outputs["X"], uv.outputs["Z"], n.value(np.asarray(level) * 0.92))
    # An unlit sky would still stand behind the glass as a black wall.
    n.surface(sky if then is None else n("MixShader", Fac=n.value(then[2]), i1=sky, i2=n("BsdfTransparent")))
    w, h = size
    wall = add("Aurora", mesh("Aurora", [(-w / 2, 0, 0), (w / 2, 0, 0), (w / 2, 0, h), (-w / 2, 0, h)], [(0, 1, 2, 3)]), mat=mat, loc=(0, distance, rise))
    wall.visible_shadow = False
    return wall


def floor(stage, rings=(), gloss=0.16, color=(0.012, 0.012, 0.03), haze=(22, 92), gone=None):
    """`gone` is a curve that takes the floor away."""
    mat, n = material("Floor", lamp=True)
    at = n("NewGeometry").outputs["Position"]
    # A trace of unevenness keeps the reflection from looking like a mirror.
    grain = n("TexNoise", Vector=at, Scale=0.22, Detail=2.0).outputs[0]
    shader = n("BsdfPrincipled", Base_Color=color, Roughness=n.math("MULTIPLY_ADD", grain, 0.14, gloss - 0.07), Specular_IOR_Level=0.7)
    for middle, start, reach, gain in rings:
        age = np.clip((stage.t - start) / 70, 0, 1)
        radius = reach * ease.out(age, 2.6)
        level = np.where((stage.t >= start) & (age < 1), (1 - age) ** 1.8, 0) * gain
        d = n("VectorMath", {"operation": "DISTANCE"}, i0=at, i1=(*middle, 0)).outputs["Value"]
        x = n.math("DIVIDE", n.math("SUBTRACT", d, n.value(radius)), n.value(0.35 + 1.6 * age))
        ring = n.math("POWER", 2.0, n.math("MULTIPLY", n.math("MULTIPLY", x, x), -1.0))
        hue = n.ramp(n.remap(d, 0, reach, smooth=False), palette.STOPS)
        shader = n("AddShader", i0=shader, i1=n("Emission", Color=hue, Strength=n.math("MULTIPLY", ring, n.value(level))))
    # Far away the floor turns to haze and lets the evening through.
    y = n("SeparateXYZ", Vector=at).outputs["Y"]
    shader = n("MixShader", Fac=n.remap(y, *haze), i1=shader, i2=n("BsdfTransparent"))
    n.surface(shader if gone is None else n("MixShader", Fac=n.value(gone), i1=shader, i2=n("BsdfTransparent")))
    size = 600.0
    return add("Floor", mesh("Floor", [(-size, -size, 0), (size, -size, 0), (size, 94.0, 0), (-size, 94.0, 0)], [(0, 1, 2, 3)]), mat=mat)
