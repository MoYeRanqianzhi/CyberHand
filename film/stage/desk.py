"""The launch planner as a physical object: one card per control."""

import json

from kit import *


def light_line(n, front, width=0.35, tail=5.0, gain=2.2):
    """A line of light moving along x, with a glow trailing behind it."""
    x = n("SeparateXYZ", Vector=n("NewGeometry").outputs["Position"]).outputs["X"]
    d = n.math("SUBTRACT", front, x)
    core = n.math("DIVIDE", d, width)
    core = n.math("POWER", 2.0, n.math("MULTIPLY", n.math("MULTIPLY", core, core), -1.0))
    wake = n.math("MULTIPLY", n.remap(d, tail, 0.0, smooth=False), n.math("GREATER_THAN", d, 0.0))
    wake = n.math("MULTIPLY", n.math("MULTIPLY", wake, wake), 0.17)
    hue = n.ramp(n.remap(x, -18, 18, smooth=False), palette.STOPS)
    return n("Emission", Color=hue, Strength=n.math("MULTIPLY", n.math("ADD", core, wake), gain))


def card(name, path, scan=None, rough=0.34, shade=1.0, alpha=False, glow=0.0, sequence=0, gloss=0.22):
    """Glazed ceramic with the control printed on its face. A low `gloss`
    keeps lamps from washing out small type on a large face."""
    mat, n = material(name)
    tex = picture(n, path, n("TexCoord").outputs["UV"], sequence, extension="EXTEND")
    color = tex.outputs["Color"]
    body = n("BsdfPrincipled", Base_Color=n("Mix", {"data_type": "RGBA", "blend_type": "MULTIPLY"}, i0=1.0, i6=color, i7=(shade,) * 3).outputs[2],
             Roughness=rough, Specular_IOR_Level=gloss, Coat_Weight=0.12 if gloss > 0.1 else 0.0, Coat_Roughness=0.12)
    if glow:
        n.set(body, "Emission_Color", color)
        n.set(body, "Emission_Strength", glow)
    shader = body
    if scan is not None:
        shader = n("AddShader", i0=body, i1=light_line(n, n.value(scan)))
    if alpha:
        shader = n("MixShader", Fac=tex.outputs["Alpha"], i1=n("BsdfTransparent"), i2=shader)
    n.surface(shader)
    return mat


class Planner:
    """Lay the parts out flat. `lift` raises each one by its own amount."""

    SIZE = (36.0, 22.4)
    BASE = 0.42

    def __init__(self, stage, scan=None, hover=0.9, lang=None):
        self.stage = stage
        art = CACHE / "art" / f"see-{lang or stage.lang}"
        self.parts = {p["id"]: p for p in json.loads((art / "parts.json").read_text("utf-8"))}
        self.root = add("Planner", loc=(0, 0, hover))
        self.objects = {}
        for key, p in self.parts.items():
            w, h, r = p["w"] * UNIT, p["h"] * UNIT, p["r"] * UNIT
            p["at"] = np.array([(p["x"] + p["w"] / 2) * UNIT - 18.0, 11.2 - (p["y"] + p["h"] / 2) * UNIT])
            if key == "window":
                me = slab("Window", w, h, self.BASE, r, bevel=0.1, steps=8, segments=24)
                ob = add(key, me, self.root, self._base(scan), loc=(0, 0, self.BASE / 2))
            elif p["plain"]:
                me = mesh(f"plain.{key}", [(-w / 2, -h / 2, 0), (w / 2, -h / 2, 0), (w / 2, h / 2, 0), (-w / 2, h / 2, 0)], [(0, 1, 2, 3)])
                uv = me.uv_layers.new(name="UV")
                uv.data.foreach_set("uv", np.array([0, 0, 1, 0, 1, 1, 0, 1], np.float32))
                ob = add(key, me, self.root, card(key, art / f"{key}.png", scan, alpha=True), loc=(*p["at"], self.BASE + 0.012))
                # Lettering lies on the glaze. Its own shadow would only
                # print the words a second time, slightly out of register.
                ob.visible_shadow = False
            else:
                depth = 0.26
                me = slab(f"card.{key}", w, h, depth, r, bevel=0.07)
                ob = add(key, me, self.root, card(key, art / f"{key}.png", scan), loc=(*p["at"], self.BASE - depth / 2 + 0.03))
            p["rest"] = ob.location.z
            self.objects[key] = ob

    def _base(self, scan):
        mat, n = material("Window")
        body = n("BsdfPrincipled", Base_Color=(0.93, 0.935, 0.95), Roughness=0.4, Specular_IOR_Level=0.2)
        n.surface(body if scan is None else n("AddShader", i0=body, i1=light_line(n, n.value(scan))))
        return mat

    def lift(self, amounts):
        """`amounts` maps a part to its height above the window per frame."""
        for key, z in amounts.items():
            p = self.parts[key]
            n = len(self.stage.t)
            pose(self.objects[key], np.column_stack([np.full(n, p["at"][0]), np.full(n, p["at"][1]), p["rest"] + z]))


def ring(key, w, h, r, thick=0.035, gap=0.22):
    """A hairline that hugs a control: what the program has recognized."""
    if key in bpy.data.meshes:
        return bpy.data.meshes[key]
    path = rounded(w + 2 * gap, h + 2 * gap, r + gap, 14)
    nxt, prev = np.roll(path, -1, 0), np.roll(path, 1, 0)
    normal = (nxt - prev)[:, ::-1] * [1, -1]
    normal /= np.linalg.norm(normal, axis=1, keepdims=True)
    k, n = 8, len(path)
    a = np.linspace(0, 2 * pi, k, endpoint=False)
    v = np.concatenate([np.column_stack([path + normal * thick * np.cos(x), np.full(n, thick * np.sin(x))]) for x in a])
    f = [(j * n + i, j * n + (i + 1) % n, ((j + 1) % k) * n + (i + 1) % n, ((j + 1) % k) * n + i) for j in range(k) for i in range(n)]
    return mesh(key, v, f)
