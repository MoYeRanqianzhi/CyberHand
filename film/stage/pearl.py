"""The white set: a sheet of paper without edges under a bright sky.

Shared by the opening, the macro shots, the wordmark and the finale. The sun
is high on the left, where every desktop puts it, so shadows fall to the
lower right and colored light falls with them.
"""

from kit import *

SUN = np.array([-0.40, 0.52, 1.0])
SUN = SUN / np.linalg.norm(SUN)
# Letters that stand up need light on their faces, from beside the camera.
FRONT = np.array([-0.62, -0.58, 1.0])
FRONT = FRONT / np.linalg.norm(FRONT)
LIGHT = 2.75  # sun irradiance, most of what makes the paper white
WHITE = (0.955, 0.965, 0.99)
PAPER = (0.86, 0.863, 0.870)

# White cards need something to stand on. A tinted sheet from the same sweep
# of color separates them without looking like a different room.
MIST = (0.47, 0.56, 0.86)


def set_up(stage, level=0.52, light=LIGHT, backdrop=WHITE, toward=SUN, color=(1.0, 0.985, 0.965)):
    """`level`, `light` and `color` may be curves, for a set where the
    evening falls while the camera runs."""
    studio(stage, "pearl", level, seen=backdrop)
    key = sun(toward, 1.0, 0.55)
    if np.ndim(color) == 1:
        key.data.color = color
    else:
        bake(key.data, "color", color)
    if np.isscalar(light):
        key.data.energy = light
    else:
        bake(key.data, "energy", light)


def window(n, at, center, size):
    """Floor position to the 0..1 square of a picture lying on it. The
    center may be a point or one row per frame."""
    center, size = np.asarray(center, float), np.broadcast_to(np.asarray(size, float), 2)
    offset = 0.5 - center / size
    if offset.ndim == 1:
        shift = (offset[0], offset[1], 0)
    else:
        shift = n("CombineXYZ", X=n.value(offset[:, 0]), Y=n.value(offset[:, 1]), Z=0.0)
    return n("VectorMath", {"operation": "MULTIPLY_ADD"}, i0=at, i1=(1 / size[0], 1 / size[1], 0), i2=shift).outputs[0]


def floor(stage, prints=(), lights=(), rings=(), fade=(26, 90), rough=0.42, spec=0.25, center=(0, 0), paper=PAPER, backdrop=WHITE, blush=None):
    """Paper with artwork printed on it and caustics lying on top.

    A print is a dict with `path`, `center` and `size`, plus any of
    `frames` for a sequence, `shown` for a fade and `front` for ink that
    develops as a line of light crosses it from left to right.
    A light is what `caustics` returned, plus its `gain`.
    A ring is (center, start frame) for the ripple left by a click, with an
    optional reach, life and strength.
    `blush` is a second paper color that takes over toward the right.
    """
    mat, n = material("Paper", lamp=True)
    at = n("NewGeometry").outputs["Position"]
    x = n("SeparateXYZ", Vector=at).outputs["X"]
    paper, backdrop = n.tint(paper), n.tint(backdrop)
    sheet = paper if blush is None else n.blend(paper, n.tint(blush), n.remap(x, -30, 34))
    color, extra = (1, 1, 1), []
    for p in prints:
        tex = picture(n, p["path"], window(n, at, p["center"], p["size"]), p.get("frames", 0))
        cover = tex.outputs["Alpha"]
        if "shown" in p:
            cover = n.math("MULTIPLY", cover, n.value(p["shown"]))
        if "front" in p:
            behind = n.math("SUBTRACT", n.value(p["front"]), x)
            hot = n.math("DIVIDE", n.math("SUBTRACT", behind, 0.9), 1.5)
            hot = n.math("POWER", 2.0, n.math("MULTIPLY", n.math("MULTIPLY", hot, hot), -1.0))
            hue = n.ramp(n.remap(x, -13, 13, smooth=False), palette.STOPS)
            extra.append(n("Emission", Color=hue, Strength=n.math("MULTIPLY", n.math("MULTIPLY", hot, cover), 1.15)))
            cover = n.math("MULTIPLY", cover, n.remap(behind, -0.2, 1.3))
        color = n.blend(color, tex.outputs["Color"], cover)
    base = n("Mix", {"data_type": "RGBA", "blend_type": "MULTIPLY"}, i0=1.0, i6=sheet, i7=color).outputs[2]
    body = n("BsdfPrincipled", Base_Color=base, Roughness=rough, Specular_IOR_Level=spec)
    total = None
    for l in lights:
        tex = picture(n, l["path"], window(n, at, l["center"], 2 * l["half"]), l["frames"], noncolor=True)
        part = n("VectorMath", {"operation": "SCALE"}, i0=tex.outputs["Color"])
        n.set(part, "Scale", n.value(np.asarray(l["gain"], float) / pi if np.ndim(l["gain"]) else l["gain"] / pi))
        total = part.outputs[0] if total is None else n("VectorMath", {"operation": "ADD"}, i0=total, i1=part).outputs[0]
    if total is not None:
        n.set(body, "Emission_Color", n("Mix", {"data_type": "RGBA", "blend_type": "MULTIPLY"}, i0=1.0, i6=total, i7=base).outputs[2])
        n.set(body, "Emission_Strength", 1.0)
    shader = body
    for middle, start, *size in rings:
        extra.append(ripple(stage, n, at, middle, start, *size))
    for light in extra:
        shader = n("AddShader", i0=shader, i1=light)
    # The paper dissolves into the backdrop, so no horizon ever shows.
    away = n("VectorMath", {"operation": "DISTANCE"}, i0=at, i1=(*center, 0)).outputs["Value"]
    sky = n("Emission", Color=backdrop)
    n.surface(n("MixShader", Fac=n.remap(away, *fade), i1=shader, i2=sky))
    size = 400.0
    plane = mesh("Paper", [(-size, -size, 0), (size, -size, 0), (size, size, 0), (-size, size, 0)], [(0, 1, 2, 3)])
    return add("Paper", plane, mat=mat)


def ripple(stage, n, at, middle, start, reach=3.4, life=54, gain=1.5):
    """A click leaves a ring of light that widens and thins as it goes."""
    age = np.clip((stage.t - start) / life, 0, 1)
    radius = 0.12 + reach * ease.out(age, 3)
    level = np.where((stage.t >= start) & (age < 1), (1 - age) ** 1.6, 0)
    d = n("VectorMath", {"operation": "DISTANCE"}, i0=at, i1=(*middle, 0)).outputs["Value"]
    x = n.math("DIVIDE", n.math("SUBTRACT", d, n.value(radius)), n.value((0.05 + 0.10 * age) * (reach / 3.4) ** 0.65))
    ring = n.math("POWER", 2.0, n.math("MULTIPLY", n.math("MULTIPLY", x, x), -1.0))
    hue = n.blend((0.02, 0.72, 1.0), (0.62, 0.30, 1.0), n.remap(d, 0.2, reach))
    return n("Emission", Color=hue, Strength=n.math("MULTIPLY", ring, n.value(level * gain)))
