"""Sculpted keycaps with a dished top and a legend that can light up."""

from kit import *


def keycap(key, w=1.74, h=1.74, height=0.98, r=0.30, taper=0.17, dish=0.085, segments=14):
    """Rings from the skirt to the middle of the dish, lofted together."""
    if key in bpy.data.meshes:
        return bpy.data.meshes[key]
    soft, rings = 0.13, []
    for z in np.linspace(0, height - soft, 6):
        rings.append((taper * (z / height) ** 1.25, z))
    for a in np.linspace(0, pi / 2, 9)[1:]:
        rings.append((taper + soft * (1 - np.cos(a)), height - soft + soft * np.sin(a)))
    inner = min(w, h) / 2 - taper - soft
    for u in np.linspace(0, 1, 15)[1:-1]:
        rings.append((taper + soft + inner * u, height - dish * (1 - (1 - u) ** 2) * ease.smooth(np.clip(u * 2.2, 0, 1))))
    v, f = [], []
    for inset, z in rings:
        ring = rounded(w - 2 * inset, h - 2 * inset, max(r - 0.35 * inset, 0.02), segments)
        v.append(np.column_stack([ring, np.full(len(ring), z)]))
    n = len(v[0])
    v = np.vstack(v)
    me = bpy.data.meshes.new(key)
    for k in range(len(rings) - 1):
        f += [[k * n + i, k * n + (i + 1) % n, (k + 1) * n + (i + 1) % n, (k + 1) * n + i] for i in range(n)]
    f.append(list(range((len(rings) - 1) * n, len(rings) * n)))
    f.append(list(range(n - 1, -1, -1)))
    me.from_pydata(v.tolist(), [], f)
    me.polygons.foreach_set("use_smooth", np.ones(len(me.polygons), bool))
    me.set_sharp_from_angle(angle=radians(60))
    me.update()
    return me


def legend(parent, name, pack, at, mat, depth=0.012):
    """Lay a line of type in the dish of a key, centered on `at`."""
    size = pack["size"]
    for i, g in enumerate(pack["glyphs"]):
        if g["contours"]:
            ob = add(f"{name}.{i}", letter(f"legend.{name}.{i}", g["contours"], depth, 0.004), parent, mat)
            ob.location = (at[0] + g["x"] - pack["width"] / 2, at[1] + g["y"] - 0.36 * size, at[2])
            ob.visible_shadow = False


def ink(stage, name, off, on, level):
    """Legend paint that glows with `level`, one value per frame."""
    mat, n = material(name)
    x = n.value(level)
    body = n("BsdfPrincipled", Base_Color=n.blend(off, on, x), Roughness=0.5, Specular_IOR_Level=0.2)
    n.set(body, "Emission_Color", on)
    n.set(body, "Emission_Strength", n.math("MULTIPLY", x, 2.6))
    n.surface(body)
    return mat


def stroke(t, at, hold=5, depth=0.42):
    """How far a key has traveled when it is struck at frame `at`."""
    down = ease.out(ease.ramp(t, at - 3, at), 2)
    return -depth * (down - np.where(t >= at + hold, ease.spring(t, at + hold, 13, 0.55), 0))
