"""Shared building blocks for every set: meshes, materials, lights, camera.

Runs inside Blender. One stage unit is ten logical desktop pixels, so the
pointer stands about 2.6 units tall. Motion arrives as numpy arrays with one
row per frame and is baked to linear keys, which gives Cycles real subframe
positions for motion blur.
"""

from math import pi, radians
from pathlib import Path
import sys

import bpy
from bpy_extras.anim_utils import action_ensure_channelbag_for_slot
from mathutils import Matrix, Quaternion, Vector
import numpy as np

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "film"))
import ease  # noqa: E402
import palette  # noqa: E402
import plan  # noqa: E402

CACHE = ROOT / ".cache"
UNIT = 0.1
TIP = 1.335  # from the middle of the arrow to its hotspot, in stage units


def srgb(code):
    """Hex from the product palette to the linear values Cycles expects."""
    c = np.array([int(code[i : i + 2], 16) for i in (0, 2, 4)]) / 255
    return tuple(np.where(c <= 0.04045, c / 12.92, ((c + 0.055) / 1.055) ** 2.4))


class Stage:
    """One shot being filmed: its clock, its language and its scene."""

    def __init__(self, shot, lang="zh"):
        self.name, self.lang = shot, lang
        self.start, self.length = plan.SHOTS[shot]
        # One extra frame on each side keeps the shutter open past the cut.
        self.t = np.arange(-1, self.length + 1)
        self.rigs = []
        # Frames on which glass is so near that every ripple shows. They get
        # three times the light paths, see film/stage/run.py.
        self.close = range(0)
        CUTS.clear()
        bpy.ops.wm.read_factory_settings(use_empty=True)
        prefs = bpy.context.preferences.addons["cycles"].preferences
        prefs.compute_device_type = "OPTIX"
        prefs.get_devices()
        for d in prefs.devices:
            d.use = d.type == "OPTIX"
        s = self.scene = bpy.context.scene
        s.render.engine = "CYCLES"
        s.render.resolution_x, s.render.resolution_y = 2560, 1440
        s.render.fps = plan.FPS
        s.frame_start, s.frame_end = 0, self.length - 1
        s.render.use_persistent_data = True
        s.render.use_motion_blur = True
        s.render.motion_blur_shutter = 0.5
        s.view_settings.view_transform = "Standard"
        c = s.cycles
        c.device = "GPU"
        # The number of samples is set for each frame in film/stage/run.py.
        c.use_adaptive_sampling = True
        c.adaptive_min_samples = 16
        c.use_denoising = True
        c.denoiser = "OPENIMAGEDENOISE"
        c.denoising_use_gpu = True
        c.denoising_input_passes = "RGB_ALBEDO_NORMAL"
        c.denoising_prefilter = "ACCURATE"
        c.max_bounces = 20
        c.transmission_bounces = 18
        c.glossy_bounces = 8
        c.diffuse_bounces = 3
        c.transparent_max_bounces = 32
        c.caustics_reflective = False
        # Refracted light on the floor comes from film/caustic.py instead.
        c.caustics_refractive = False
        c.sample_clamp_indirect = 8
        s.world = bpy.data.worlds.new("World")
        s.world.use_nodes = True

    def words(self, name):
        """Glyph solids measured outside Blender by film/typeset.py."""
        import json

        return json.loads((CACHE / "cue" / f"{name}-{self.lang}.json").read_text("utf-8"))

    def cue(self, name):
        """Arrays prepared outside Blender, where text can be measured."""
        for key in (f"{self.name}-{self.lang}", self.name):
            path = CACHE / "cue" / f"{key}.npz"
            if path.exists():
                return np.load(path, allow_pickle=False)[name]
        raise FileNotFoundError(f"cue {name} for {self.name}")


# --- animation ------------------------------------------------------------


CUTS = []  # frames on which the current shot jumps to a new setup


def bake(block, path, values, first=-1):
    """Write one linear key per frame, much faster than keyframe_insert."""
    values = np.asarray(values, float)
    flat = values.ndim == 1
    values = values[:, None] if flat else values
    at = np.arange(first, first + len(values), dtype=float)
    # The shutter is open around each frame. Without a clean break halfway
    # between two setups it would smear the jump over the frames beside it.
    for c in CUTS:
        i = int(np.searchsorted(at, c))
        if not 1 < i < len(at) - 1:
            continue
        before = values[i - 1] + 0.499 * (values[i - 1] - values[i - 2])
        after = values[i] - 0.499 * (values[i + 1] - values[i])
        values = np.insert(values, i, [before, after], axis=0)
        at = np.insert(at, i, [c - 0.501, c - 0.499])
    data = block.animation_data or block.animation_data_create()
    if data.action is None:
        data.action = bpy.data.actions.new(block.name)
    if data.action_slot is None:
        data.action_slot = data.action.slots.new(block.id_type, block.name)
    bag = action_ensure_channelbag_for_slot(data.action, data.action_slot)
    n = len(values)
    co = np.empty(2 * n)
    co[0::2] = at
    for i in range(values.shape[1]):
        co[1::2] = values[:, i]
        curve = bag.fcurves.new(path, index=0 if flat else i)
        curve.keyframe_points.add(n)
        curve.keyframe_points.foreach_set("co", co)
        curve.keyframe_points.foreach_set("interpolation", np.ones(n, np.int32))
        curve.update()


def hide(ob, visible):
    """Remove an object from the frames where it has nothing to show."""
    off = (~np.asarray(visible, bool)).astype(float)
    bake(ob, "hide_render", off)


def quat(axis, angle):
    """Rotation about x, y or z for an array of angles in radians."""
    half = np.atleast_1d(np.asarray(angle, float)) / 2
    q = np.zeros((len(half), 4))
    q[:, 0], q[:, 1 + "xyz".index(axis)] = np.cos(half), np.sin(half)
    return q


def mul(*qs):
    out = qs[0]
    for b in qs[1:]:
        a = out
        n = max(len(a), len(b))
        a, b = np.broadcast_to(a, (n, 4)), np.broadcast_to(b, (n, 4))
        w = a[:, 0] * b[:, 0] - (a[:, 1:] * b[:, 1:]).sum(1)
        v = a[:, :1] * b[:, 1:] + b[:, :1] * a[:, 1:] + np.cross(a[:, 1:], b[:, 1:])
        out = np.column_stack([w, v])
    return out


def turn(q, v):
    """Rotate vectors by quaternions."""
    v = np.broadcast_to(np.asarray(v, float), (len(q), 3))
    c = np.cross(q[:, 1:], v) * 2
    return v + q[:, :1] * c + np.cross(q[:, 1:], c)


def pose(ob, loc=None, q=None, scale=None):
    if loc is not None:
        bake(ob, "location", loc)
    if q is not None:
        ob.rotation_mode = "QUATERNION"
        flip = np.where((q[1:] * q[:-1]).sum(1) < 0, -1, 1)
        q = q * np.concatenate([[1], np.cumprod(flip)])[:, None]
        bake(ob, "rotation_quaternion", q)
    if scale is not None:
        scale = np.asarray(scale, float)
        bake(ob, "scale", np.repeat(scale[:, None], 3, 1) if scale.ndim == 1 else scale)


# --- meshes ---------------------------------------------------------------


def mesh(key, v, f, normals=None, smooth=True):
    me = bpy.data.meshes.new(key)
    v, f = np.asarray(v, np.float32), np.asarray(f, np.int32)
    me.vertices.add(len(v))
    me.vertices.foreach_set("co", v.ravel())
    me.loops.add(f.size)
    me.loops.foreach_set("vertex_index", f.ravel())
    me.polygons.add(len(f))
    me.polygons.foreach_set("loop_start", np.arange(0, f.size, f.shape[1], dtype=np.int32))
    me.update(calc_edges=True)
    me.polygons.foreach_set("use_smooth", np.full(len(f), smooth))
    if normals is not None:
        me.normals_split_custom_set_from_vertices(normals.tolist())
    return me


def load(name):
    """A solid from film/model.py with its analytic normals."""
    key = f"solid.{name}"
    if key in bpy.data.meshes:
        return bpy.data.meshes[key]
    data = np.load(CACHE / "mesh" / f"{name}.npz")
    me = mesh(key, data["v"] * UNIT, data["f"], data["n"])
    if "rim" in data:
        rim = me.attributes.new("rim", "FLOAT", "POINT")
        rim.data.foreach_set("value", data["rim"].astype(np.float32))
    return me


def rounded(w, h, r, segments=16):
    """Corner points of a rounded rectangle, counterclockwise."""
    r = min(r, w / 2, h / 2)
    a = np.linspace(0, pi / 2, segments + 1)
    pts = []
    for k, (cx, cy) in enumerate(((w / 2 - r, h / 2 - r), (r - w / 2, h / 2 - r),
                                  (r - w / 2, r - h / 2), (w / 2 - r, r - h / 2))):
        pts.append(np.column_stack([cx + r * np.cos(a + k * pi / 2), cy + r * np.sin(a + k * pi / 2)]))
    return np.vstack(pts)


def slab(key, w, h, depth, r, bevel=0.02, steps=6, segments=16):
    """A rounded card with softened edges and UVs across its front face."""
    if key in bpy.data.meshes:
        return bpy.data.meshes[key]
    bevel = min(bevel, depth / 2)
    rings, half = [], depth / 2
    a = np.linspace(0, pi / 2, steps + 1)
    for z, inset in [(half - bevel + bevel * np.sin(x), bevel * (1 - np.cos(x))) for x in a[::-1]]:
        ring = rounded(w - 2 * inset, h - 2 * inset, max(r - inset, 1e-3), segments)
        rings.append(np.column_stack([ring, np.full(len(ring), z)]))
    front = rings
    back = [np.column_stack([q[:, :2], -q[:, 2]]) for q in front[::-1]]
    rings = front + back
    n = len(rings[0])
    v = np.vstack(rings)
    me = bpy.data.meshes.new(key)
    faces = [list(range(n))]
    for k in range(len(rings) - 1):
        for i in range(n):
            j = (i + 1) % n
            faces.append([k * n + j, k * n + i, (k + 1) * n + i, (k + 1) * n + j])
    faces.append(list(range(len(v) - 1, len(v) - n - 1, -1)))
    me.from_pydata(v.tolist(), [], faces)
    uv = me.uv_layers.new(name="UV")
    idx = np.empty(len(me.loops), np.int32)
    me.loops.foreach_get("vertex_index", idx)
    uv.data.foreach_set("uv", (v[idx, :2] / [w, h] + 0.5).astype(np.float32).ravel())
    me.polygons.foreach_set("use_smooth", np.ones(len(me.polygons), bool))
    me.set_sharp_from_angle(angle=radians(50))
    me.update()
    return me


def letter(key, contours, depth, bevel=0.05, center=(0, 0), detail=5):
    """A glyph as a thin plate with polished edges. The bevel eats inward, so
    the letter keeps the weight its designer gave it. Blender tears the face
    at sharp corners when the bevel is large, see `standing` for those."""
    if key in bpy.data.meshes:
        return bpy.data.meshes[key]
    curve = bpy.data.curves.new(key, "CURVE")
    curve.dimensions, curve.fill_mode = "2D", "BOTH"
    curve.extrude = max(depth / 2 - bevel, 0)
    curve.bevel_depth, curve.bevel_resolution, curve.offset = bevel, detail, -bevel
    curve.resolution_u = 14
    move = np.array([*center, 0])
    for points in contours:
        s = curve.splines.new("BEZIER")
        s.bezier_points.add(len(points) - 1)
        for b, (co, left, right) in zip(s.bezier_points, points):
            b.handle_left_type = b.handle_right_type = "FREE"
            b.co, b.handle_left, b.handle_right = [Vector((*q, 0)) - Vector(move) for q in (co, left, right)]
        s.use_cyclic_u = True
    ob = bpy.data.objects.new(key, curve)
    bpy.context.scene.collection.objects.link(ob)
    me = bpy.data.meshes.new_from_object(ob.evaluated_get(bpy.context.evaluated_depsgraph_get()))
    me.name = key
    bpy.data.objects.remove(ob)
    me.polygons.foreach_set("use_smooth", np.ones(len(me.polygons), bool))
    me.set_sharp_from_angle(angle=radians(28))
    return me


def standing(stage, name, i):
    """Letter `i` of a word that film/solids.py has turned into thick solids."""
    return mesh(f"{name}{i}", *(stage.cue(f"{name}{i}.{part}") for part in "vfn"))


def tube(key, points, radius, sides=20, closed=False, caps=0):
    """A round rod along a polyline, with an attribute that runs from 0 to 1
    so a material can reveal it as it is being drawn. `caps` adds that many
    rings at both ends to close them with a dome."""
    p = np.asarray(points, float)
    thick = np.full(len(p), float(radius))
    if caps:
        a = np.linspace(0, pi / 2, caps + 1)[1:]
        ends = [(p[0], p[0] - p[1]), (p[-1], p[-1] - p[-2])]
        first, last = [q + d / np.linalg.norm(d) * (radius * np.sin(a))[:, None] for q, d in ends]
        dome = np.maximum(radius * np.cos(a), 1e-4)
        p, thick = np.vstack([first[::-1], p, last]), np.concatenate([dome[::-1], thick, dome])
    n = len(p)
    tangent = np.gradient(p, axis=0) if not closed else np.roll(p, -1, 0) - np.roll(p, 1, 0)
    tangent /= np.maximum(np.linalg.norm(tangent, axis=1, keepdims=True), 1e-9)
    up = np.array([0.0, 0, 1]) if abs(tangent[:, 2]).max() < 0.9 else np.array([0.0, 1, 0])
    side = np.cross(tangent, up)
    side /= np.maximum(np.linalg.norm(side, axis=1, keepdims=True), 1e-9)
    lift = np.cross(side, tangent)
    a = np.linspace(0, 2 * pi, sides, endpoint=False)
    along = np.concatenate([[0], np.cumsum(np.linalg.norm(np.diff(p, axis=0), axis=1))])
    v = (p[:, None] + thick[:, None, None] * (np.cos(a)[None, :, None] * side[:, None] + np.sin(a)[None, :, None] * lift[:, None])).reshape(-1, 3)
    f = [(i * sides + j, i * sides + (j + 1) % sides, (i + 1) * sides + (j + 1) % sides, (i + 1) * sides + j) for i in range(n - 1) for j in range(sides)]
    me = mesh(key, v, f)
    path = me.attributes.new("along", "FLOAT", "POINT")
    path.data.foreach_set("value", np.repeat(along / along[-1], sides).astype(np.float32))
    return me


def bundle(key, parts, **values):
    """Many small meshes as one object. Each keyword is a list with one
    array of point values per part, stored as an attribute of that name."""
    v, f, at = [], [], 0
    for me in parts:
        co, idx = np.empty(3 * len(me.vertices), np.float32), np.empty(len(me.loops), np.int32)
        me.vertices.foreach_get("co", co)
        me.loops.foreach_get("vertex_index", idx)
        v.append(co.reshape(-1, 3))
        f.append(idx.reshape(len(me.polygons), -1) + at)
        at += len(me.vertices)
    whole = mesh(key, np.vstack(v), np.vstack(f))
    for name, rows in values.items():
        whole.attributes.new(name, "FLOAT", "POINT").data.foreach_set("value", np.concatenate(rows).astype(np.float32))
    for me in parts:
        bpy.data.meshes.remove(me)
    return whole


def ribbon(key, points, half, up=(0, 1, 0)):
    """A flat strip along a polyline that faces `up`, for light with a soft
    edge. "along" runs from 0 to 1 and "across" is the distance to the
    middle in stage units."""
    p = np.asarray(points, float)
    n = len(p)
    tangent = np.gradient(p, axis=0)
    side = np.cross(tangent, up)
    side /= np.maximum(np.linalg.norm(side, axis=1, keepdims=True), 1e-9)
    path = np.concatenate([[0], np.cumsum(np.linalg.norm(np.diff(p, axis=0), axis=1))])
    v = np.stack([p - side * half, p + side * half], 1).reshape(-1, 3)
    f = [(2 * i, 2 * i + 1, 2 * i + 3, 2 * i + 2) for i in range(n - 1)]
    me = mesh(key, v, f)
    for name, values in (("along", np.repeat(path / path[-1], 2)), ("across", np.tile([-half, half], n))):
        me.attributes.new(name, "FLOAT", "POINT").data.foreach_set("value", values.astype(np.float32))
    return me


def add(name, data=None, parent=None, mat=None, loc=(0, 0, 0), rot=(0, 0, 0), scale=1.0):
    ob = bpy.data.objects.new(name, data)
    bpy.context.scene.collection.objects.link(ob)
    ob.location, ob.rotation_euler = loc, rot
    ob.scale = (scale,) * 3 if np.isscalar(scale) else scale
    ob.parent = parent
    if mat is not None:
        if not data.materials:
            data.materials.append(None)
        ob.material_slots[0].link = "OBJECT"
        ob.material_slots[0].material = mat
    return ob


# --- shading --------------------------------------------------------------


class Nodes:
    """A terse way to write shader graphs without losing their structure.

    Call it with a node type, optional properties and inputs by name.
    Inputs that share a name are reached by position, as `i0`, `i1`.
    """

    def __init__(self, tree):
        self.tree = tree
        tree.nodes.clear()

    def __call__(self, kind, _props=None, **inputs):
        node = self.tree.nodes.new("ShaderNode" + kind)
        for k, v in (_props or {}).items():
            setattr(node, k, v)
        for k, v in inputs.items():
            self.set(node, k, v)
        return node

    def set(self, node, key, value):
        key = key.replace("_", " ")
        sock = node.inputs[int(key[1:])] if key[0] == "i" and key[1:].isdigit() else node.inputs[key]
        if hasattr(value, "is_output"):
            self.tree.links.new(value, sock)
        elif hasattr(value, "outputs"):
            self.tree.links.new(value.outputs[0], sock)
        else:
            if sock.type == "RGBA" and len(value) == 3:
                value = (*value, 1)
            sock.default_value = value

    def math(self, op, *args, clamp=False):
        node = self("Math", {"operation": op, "use_clamp": clamp})
        for i, a in enumerate(args):
            self.set(node, f"i{i}", a)
        return node.outputs[0]

    def remap(self, x, a, b, lo=0.0, hi=1.0, smooth=True):
        kind = "SMOOTHSTEP" if smooth else "LINEAR"
        return self("MapRange", {"interpolation_type": kind}, Value=x, From_Min=a, From_Max=b, To_Min=lo, To_Max=hi).outputs[0]

    def tint(self, color):
        """A color, or one color per frame."""
        if np.ndim(color) == 1:
            return tuple(color)
        color = np.asarray(color)
        return self("CombineColor", Red=self.value(color[:, 0]), Green=self.value(color[:, 1]), Blue=self.value(color[:, 2])).outputs[0]

    def value(self, values, name=None):
        """A number that follows a baked curve, or stays put."""
        node = self("Value")
        if name:
            node.name = name
        if np.isscalar(values):
            node.outputs[0].default_value = values
        else:
            node.outputs[0].default_value = float(values[1])
            bake(self.tree, f'nodes["{node.name}"].outputs[0].default_value', values)
        return node.outputs[0]

    def blend(self, a, b, fac):
        node = self("Mix", {"data_type": "RGBA"}, i0=fac, i6=a, i7=b)
        return node.outputs[2]

    def ramp(self, fac, stops, mode="EASE"):
        node = self("ValToRGB", Fac=fac)
        r = node.color_ramp
        r.interpolation = mode
        while len(r.elements) < len(stops):
            r.elements.new(0.5)
        for e, (at, color) in zip(r.elements, stops):
            e.position, e.color = at, (*color, 1)
        return node.outputs[0]

    def surface(self, shader):
        self("OutputMaterial", Surface=shader)


def material(name, lamp=False):
    """A new material and its node writer. Only a `lamp` is sampled as a
    light source. Everything else that glows is still seen and reflected,
    but does not add a million triangles to the light tree on every frame.
    """
    mat = bpy.data.materials.new(name)
    mat.use_nodes = True
    mat.cycles.emission_sampling = "AUTO" if lamp else "NONE"
    return mat, Nodes(mat.node_tree)


def crystal(n, ior=1.47, abbe=16.0, tint=(0.78, 0.92, 1.0), rough=0.0, film=0.0):
    """Clear glass whose edges and highlights split into color. The faint
    tint only shows where light has bounced around inside, at the rim."""
    return n(
        "BsdfPrincipled", Base_Color=tint, Roughness=rough, IOR=ior,
        Transmission_Weight=1.0, Transmission_Dispersion_Scale=1.0,
        Transmission_Dispersion_Abbe_Number=abbe,
        Thin_Film_Thickness=film, Thin_Film_IOR=1.33,
    )


def paint(name, color, rough=0.4, spec=0.4, emit=0.0, coat=0.0, metal=0.0):
    mat, n = material(name)
    n.surface(n("BsdfPrincipled", Base_Color=color, Roughness=rough, Specular_IOR_Level=spec,
                Emission_Color=color, Emission_Strength=emit, Coat_Weight=coat, Coat_Roughness=0.08, Metallic=metal))
    return mat


def ball(key, radius, rings=24):
    if key in bpy.data.meshes:
        return bpy.data.meshes[key]
    me = bpy.data.meshes.new(key)
    import bmesh

    b = bmesh.new()
    bmesh.ops.create_uvsphere(b, u_segments=2 * rings, v_segments=rings, radius=radius)
    b.to_mesh(me)
    b.free()
    me.polygons.foreach_set("use_smooth", np.ones(len(me.polygons), bool))
    return me


def glow_mat(name, color, strength):
    mat, n = material(name)
    n.surface(n("Emission", Color=color, Strength=n.value(strength)))
    return mat


def image(path, sequence=0, noncolor=False):
    """An image, or a sequence with one file per frame starting at zero."""
    img = bpy.data.images.load(str(path), check_existing=True)
    if noncolor:
        img.colorspace_settings.name = "Non-Color"
    if sequence:
        img.source = "SEQUENCE"
        # A short sequence holds its last frame for the rest of the shot.
        img["last"] = sequence - 1
    return img


def picture(n, path, vector=None, sequence=0, extension="CLIP", noncolor=False):
    node = n("TexImage", {"extension": extension, "interpolation": "Cubic"})
    if not Path(path).exists():
        # The first pass over a shot only records poses for the photon
        # tracer. Its light has not been computed yet, so stay dark.
        node.image = bpy.data.images.new("Pending", 4, 4, float_buffer=True)
        sequence = 0
    else:
        node.image = image(path, sequence, noncolor)
    if sequence:
        user = node.image_user
        user.frame_duration, user.frame_start, user.frame_offset = sequence, 0, -1
        user.use_auto_refresh = True
    if vector is not None:
        n.set(node, "Vector", vector)
    return node


# --- the pointer ----------------------------------------------------------


class Pointer:
    """The hero. `wake` moves from 0, an ordinary flat cursor, to 1, glass.

    The empty sits exactly on the hotspot. Rotating it swings the body while
    the tip stays on target, the way the product treats a click.
    """

    def __init__(self, stage, name="Pointer", wake=None, solid="pointer", hue=None, glow=1.0,
                 core=True, flow=0.0, abbe=16.0, clear=0.42, scale=1.0, bead=None, veil=None):
        self.stage = stage
        self.root = add(name)
        self.root.rotation_mode = "QUATERNION"
        offset = (0, -TIP, 0)
        self.body = add(name + ".Body", None, self.root)
        self.shell = add(name + ".Shell", load(solid), self.body, self._shell(name, wake, abbe), loc=offset)
        self.core = None
        if core:
            self.core = add(name + ".Core", load("core"), self.body, self._core(name, wake, hue, glow, flow, clear, veil), loc=offset)
        self.bead = None
        if bead is not None:
            # The hotspot is a pearl of light set into the very tip.
            self.bead = add(name + ".Bead", ball("Bead", 0.033), self.body,
                            glow_mat(name + ".Bead", (0.72, 0.97, 1.0), bead), loc=(0, -0.150, 0))
        for ob in (self.shell, self.core, self.bead):
            if ob:
                ob.visible_diffuse = False
        self.root.scale = (scale,) * 3

    def _along(self, n):
        """0 at the tip and 1 at the end of the tail."""
        xyz = n("SeparateXYZ", Vector=n("TexCoord").outputs["Object"])
        return n.remap(xyz.outputs["Y"], 1.34, -1.26, smooth=False)

    def _shell(self, name, wake, abbe):
        mat, n = material(name + ".Shell")
        glass = crystal(n, abbe=abbe)
        if wake is None:
            n.surface(glass)
            return mat
        # The desktop arrow: a black face inside a white outline, without
        # any shading, so it reads as flat until light runs through it.
        rim = n("Attribute", {"attribute_name": "rim"}).outputs["Fac"]
        face = n.remap(rim, 1.02, 1.26)
        flat = n("Emission", Color=n.blend((0.93, 0.93, 0.95), (0.012, 0.013, 0.018), face), Strength=1.0)
        along = self._along(n)
        front = n.value(np.interp(wake, [0, 1], [-0.25, 1.25]))
        asleep = n.remap(n.math("SUBTRACT", along, front), -0.10, 0.02)
        edge = n.math("MULTIPLY", n.math("SUBTRACT", along, front), 11.0)
        spark = n.math("POWER", 2.0, n.math("MULTIPLY", n.math("MULTIPLY", edge, edge), -1.0))
        line = n("Emission", Color=(0.35, 0.93, 1.0), Strength=n.math("MULTIPLY", spark, 7.0))
        n.surface(n("AddShader", i0=n("MixShader", Fac=asleep, i1=glass, i2=flat), i1=line))
        return mat

    def _core(self, name, wake, hue, strength, flow, clear, veil=None):
        """Light held inside the glass: a sheet of color with currents in it.

        Two warped waves cross each other. Where a crest is thin and bright
        it reads as a filament, and as they drift the sheet never repeats.
        """
        mat, n = material(name + ".Core")
        along = self._along(n)
        co = n("TexCoord").outputs["Object"]
        shift = n("CombineXYZ", X=0.0, Y=n.value(self.stage.t * 0.0045 * flow), Z=n.value(self.stage.t * 0.0030 * flow))
        warped = n("VectorMath", {"operation": "ADD"}, i0=co, i1=shift).outputs[0]
        wave = n("TexNoise", Vector=warped, Scale=0.62, Detail=0.0).outputs[0]
        fine = n("TexNoise", Vector=warped, Scale=1.15, Detail=1.0, Roughness=0.35).outputs[0]
        x = n.math("ADD", along, n.math("MULTIPLY_ADD", wave, 0.75, -0.375))
        if hue is None:
            color = n.ramp(x, palette.STOPS)
        else:
            base = np.array(hue)
            pale = tuple(1 - (1 - base) * 0.42)
            color = n.ramp(x, [(0.0, pale), (0.45, tuple(base)), (1.0, tuple(base * 0.55))])
        xyz = n("SeparateXYZ", Vector=co)
        silk = 0.0
        for lean, pitch, bend, width in ((0.55, 5.2, 13.0, 0.17), (-0.38, 3.7, 10.0, 0.24)):
            line = n.math("ADD", xyz.outputs["X"], n.math("MULTIPLY", xyz.outputs["Y"], lean))
            phase = n.math("ADD", n.math("MULTIPLY", line, pitch), n.math("MULTIPLY", fine, bend))
            crest = n.math("DIVIDE", n.math("SINE", phase), width)
            peak = n.math("POWER", 2.0, n.math("MULTIPLY", n.math("MULTIPLY", crest, crest), -1.0))
            silk = n.math("ADD", silk, peak)
        facing = n("LayerWeight", Blend=0.5).outputs["Facing"]
        rim = n.math("POWER", facing, 2.2)
        # Filaments and the turned edge go toward white, the rest stays pure.
        light = n.math("ADD", n.math("MULTIPLY", silk, 0.16), n.math("MULTIPLY", rim, 0.5), clamp=True)
        color = n.blend(color, (0.93, 0.98, 1.0), light)
        level = n.math("MULTIPLY", strength, n.math("MULTIPLY_ADD", silk, 0.26, 0.86))
        cover = n.math("ADD", n.remap(facing, 0.0, 1.0, 1 - clear, 1.0, smooth=False), n.math("MULTIPLY", silk, 0.16), clamp=True)
        if wake is not None:
            front = n.value(np.interp(wake, [0, 1], [-0.25, 1.25]))
            cover = n.math("MULTIPLY", cover, n.remap(n.math("SUBTRACT", front, along), 0.0, 0.10))
        if veil is not None:
            cover = n.math("MULTIPLY", cover, n.value(veil))
        n.surface(n("MixShader", Fac=cover, i1=n("BsdfTransparent"), i2=n("Emission", Color=color, Strength=level)))
        return mat

    def move(self, tip, q, scale=None):
        pose(self.root, tip, q, scale)

    def clear(self, tip, q, below=0.0, gap=0.10, sight=None, calm=8, scale=None):
        """Lift a path so that no part of the glass sinks into what lies below.

        A leaning body hangs lower than the tip that everything aims with, and
        a surface would cut its bright lower edge away. `below` is the height
        of that surface: a number, one number a frame, or a function of x and
        y for a set with steps. The path starts to rise `calm` frames ahead
        and never jumps. With `sight`, the elevation and azimuth of the camera
        in degrees, the tip rises along the line toward the lens, so it stays
        where it was in the picture. `scale` is needed only for a pointer that
        gets its size from `move`.
        """
        me = self.shell.data
        v = np.empty(3 * len(me.vertices), np.float32)
        me.vertices.foreach_get("co", v)
        v = v.reshape(-1, 3)
        v = (v[np.random.default_rng(1).choice(len(v), 900, replace=False)] - [0, TIP, 0]) * (scale or self.root.scale[0])
        # One rotation matrix per frame turns all the points at once.
        axes = np.stack([turn(q, e) for e in np.eye(3)], axis=2)
        body = np.einsum("fij,pj->fpi", axes, v)
        rise = np.zeros((len(tip), 3)) + [0, 0, 1]
        if sight is not None:
            up, side = (np.radians(np.broadcast_to(np.asarray(a, float), len(tip))) for a in sight)
            rise[:, 0], rise[:, 1] = np.sin(side) / np.tan(up), -np.cos(side) / np.tan(up)
        window = np.hanning(2 * calm + 3)[1:-1]
        path = np.array(tip, float)
        # Moving toward the lens can bring the glass over another step of the
        # set, so the path is checked again after it has been lifted.
        for _ in range(3):
            at = path[:, None] + body
            floor = below(at[..., 0], at[..., 1]) if callable(below) else np.reshape(np.asarray(below, float), (-1, 1))
            need = np.maximum((floor + gap - at[..., 2]).max(1), 0)
            # The highest need nearby, smoothed over the same span, is never
            # less than what this frame asks for.
            near = np.lib.stride_tricks.sliding_window_view(np.pad(need, 2 * calm, "edge"), 2 * calm + 1).max(1)
            path = path + rise * np.convolve(near, window / window.sum(), "valid")[:, None]
        return path


# On the desktop the arrow leans thirty degrees, with its tip at upper left.
LEAN = quat("z", radians(30))


# --- light and camera -----------------------------------------------------


def studio(stage, name, level=1.0, seen=None, then=None):
    """Surround the glass with softboxes. The camera sees `seen` instead.

    `then` is the name, the level and the share of a second set of softboxes.
    Its share runs from 0 to 1, for a shot that ends in the light of the next
    one. Only glass and polish catch it, everything matte stays dark.
    """
    n = Nodes(stage.scene.world.node_tree)

    def room(name, level):
        env = n("TexEnvironment")
        env.image = image(CACHE / "env" / f"{name}.exr")
        return n("Background", Color=env.outputs[0], Strength=n.value(level))

    lit = room(name, level)
    if then is not None:
        path = n("LightPath")
        blind = n.math("MAXIMUM", path.outputs["Is Camera Ray"], path.outputs["Is Diffuse Ray"])
        after = n("MixShader", Fac=blind, i1=room(*then[:2]), i2=n("Background", Color=(0, 0, 0), Strength=0.0))
        lit = n("MixShader", Fac=n.value(then[2]), i1=lit, i2=after)
    if seen is not None:
        ray = n("LightPath").outputs["Is Camera Ray"]
        lit = n("MixShader", Fac=ray, i1=lit, i2=n("Background", Color=n.tint(seen), Strength=1.0))
    n("OutputWorld", Surface=lit)


def sun(direction, strength, angle=0.6, color=(1, 1, 1)):
    """Even light over a surface of any size. `direction` points at the sun."""
    light = bpy.data.lights.new("Sun", "SUN")
    light.energy, light.angle, light.color = strength, radians(angle), color
    ob = add("Sun", light)
    ob.rotation_mode = "QUATERNION"
    ob.rotation_quaternion = Vector(direction).to_track_quat("Z", "Y")
    return ob


def area(name, size, power, loc, target=(0, 0, 0), color=(1, 1, 1), spread=180):
    light = bpy.data.lights.new(name, "AREA")
    light.shape = "RECTANGLE"
    light.size, light.size_y = (size, size) if np.isscalar(size) else size
    light.energy, light.color, light.spread = power, color, radians(spread)
    ob = add(name, light, loc=loc)
    ob.rotation_mode = "QUATERNION"
    ob.rotation_quaternion = (Vector(target) - Vector(loc)).to_track_quat("-Z", "Y")
    return ob


def camera(stage, target, distance, elevation, azimuth=0.0, roll=0.0, lens=85.0, fstop=None, focus=None):
    """An orbiting camera. Every argument is a constant or one row a frame.

    Elevation is 90 degrees straight above and 0 at eye level. Azimuth 0
    looks toward +y, so the top of the frame is the far side of the floor.
    """
    n = len(stage.t)
    full = lambda x, k=None: np.broadcast_to(np.asarray(x, float), (n,) if k is None else (n, k))
    target, distance = full(target, 3), full(distance)
    q = mul(quat("z", np.radians(full(azimuth))), quat("x", np.radians(90 - full(elevation))),
            quat("z", np.radians(full(roll))))
    eye = target + turn(q, (0, 0, 1)) * distance[:, None]
    data = bpy.data.cameras.new("Camera")
    data.clip_start, data.clip_end = 0.02, 2000
    ob = add("Camera", data)
    pose(ob, eye, q)
    if np.isscalar(lens):
        data.lens = lens
    else:
        bake(data, "lens", full(lens))
    if fstop is not None:
        data.dof.use_dof = True
        if np.isscalar(fstop):
            data.dof.aperture_fstop = fstop
        else:
            bake(data, "dof.aperture_fstop", full(fstop))
        at = target if focus is None else full(focus, 3)
        forward = turn(q, (0, 0, -1))
        bake(data, "dof.focus_distance", ((at - eye) * forward).sum(1))
    stage.scene.camera = ob
    return ob


def caustics(stage, name, ob, light, strength, center, half, angle=0.6, solid="pointer", soul=1.0, photons=40e6):
    """Ask film/caustic.py for the light that `ob` throws on the floor.

    `strength` is the sun's irradiance. `center` is one floor position, or a
    row per frame when the lit area travels with the glass. On dark paper
    with a high gain the grain of too few `photons` starts to swim. Returns
    what a floor material needs to show the result.
    """
    center = np.broadcast_to(np.asarray(center, float), (len(stage.t), 2))
    stage.rigs.append(dict(name=name, ob=ob, light=np.asarray(light, float), strength=strength,
                           center=center[1:-1], half=half, angle=angle, solid=solid, soul=soul, photons=photons))
    first = CACHE / "caustic" / f"{stage.name}-{stage.lang}" / name / "0000.exr"
    return dict(path=first, center=center, half=half, frames=stage.length)
