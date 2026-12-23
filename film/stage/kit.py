"""Shared building blocks for every set: meshes, materials, lights, camera.

Runs inside Blender. One stage unit is ten logical desktop pixels, so the
pointer stands about 2.6 units tall and a finger-sized button is 4 wide.
"""

from math import radians
from pathlib import Path

import bpy
import numpy as np
from mathutils import Euler, Matrix, Quaternion, Vector

ROOT = Path(__file__).resolve().parents[2]
MESH = ROOT / "assets" / "mesh"
UNIT = 0.1

CYAN = (0.006, 0.84, 1.0)
AZURE = (0.02, 0.22, 1.0)
LILAC = (0.60, 0.27, 1.0)
PINK = (1.0, 0.22, 0.62)
PEARL = (0.91, 1.0, 1.0)


def srgb(code):
    """Hex from the product palette to the linear values Cycles expects."""
    c = np.array([int(code[i : i + 2], 16) for i in (0, 2, 4)]) / 255
    return tuple(np.where(c <= 0.04045, c / 12.92, ((c + 0.055) / 1.055) ** 2.4))


def reset(width=1920, height=1080, samples=96, fps=60):
    bpy.ops.wm.read_factory_settings(use_empty=True)
    prefs = bpy.context.preferences.addons["cycles"].preferences
    prefs.compute_device_type = "OPTIX"
    prefs.get_devices()
    for d in prefs.devices:
        d.use = d.type == "OPTIX"
    s = bpy.context.scene
    s.render.engine = "CYCLES"
    s.render.resolution_x, s.render.resolution_y = width, height
    s.render.fps = fps
    s.render.film_transparent = False
    s.render.use_persistent_data = True
    s.view_settings.view_transform = "Standard"
    c = s.cycles
    c.device = "GPU"
    c.samples = samples
    c.use_adaptive_sampling = True
    c.adaptive_threshold = 0.02
    c.adaptive_min_samples = 24
    c.use_denoising = True
    c.denoiser = "OPTIX"
    c.denoising_input_passes = "RGB_ALBEDO_NORMAL"
    c.max_bounces = 24
    c.transmission_bounces = 20
    c.glossy_bounces = 10
    c.diffuse_bounces = 3
    c.transparent_max_bounces = 24
    c.caustics_reflective = False
    c.caustics_refractive = True
    c.blur_glossy = 0.2
    c.sample_clamp_indirect = 12
    s.world = bpy.data.worlds.new("World")
    return s


def load(name, smooth=True):
    """Import a solid from film/model.py, keeping its analytic normals."""
    key = f"solid.{name}"
    if key in bpy.data.meshes:
        return bpy.data.meshes[key]
    data = np.load(MESH / f"{name}.npz")
    me = bpy.data.meshes.new(key)
    v, f, n = data["v"] * UNIT, data["f"], data["n"]
    me.vertices.add(len(v))
    me.vertices.foreach_set("co", v.astype(np.float32).ravel())
    me.loops.add(f.size)
    me.loops.foreach_set("vertex_index", f.ravel())
    me.polygons.add(len(f))
    me.polygons.foreach_set("loop_start", np.arange(0, f.size, 3, dtype=np.int32))
    me.update(calc_edges=True)
    me.polygons.foreach_set("use_smooth", np.ones(len(f), bool))
    me.normals_split_custom_set_from_vertices(n.tolist())
    return me


def add(name, data, parent=None, mat=None, loc=(0, 0, 0), rot=(0, 0, 0), scale=1.0):
    ob = bpy.data.objects.new(name, data)
    bpy.context.scene.collection.objects.link(ob)
    ob.location = loc
    ob.rotation_euler = rot
    ob.scale = (scale,) * 3 if np.isscalar(scale) else scale
    ob.parent = parent
    if mat is not None and data is not None:
        if data.materials:
            ob.material_slots[0].link = "OBJECT"
            ob.material_slots[0].material = mat
        else:
            data.materials.append(mat)
    return ob


class Nodes:
    """A terse way to write shader graphs without losing their structure."""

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


def material(name):
    mat = bpy.data.materials.new(name)
    mat.use_nodes = True
    return mat, Nodes(mat.node_tree)


def ramp(n, fac, stops, mode="EASE"):
    node = n("ValToRGB", Fac=fac)
    r = node.color_ramp
    r.interpolation = mode
    while len(r.elements) < len(stops):
        r.elements.new(0.5)
    for e, (at, color) in zip(r.elements, stops):
        e.position, e.color = at, (*color, 1)
    return node


def glass(name="Glass", ior=1.47, abbe=18.0, dispersion=1.0, film=0.0, tint=(1, 1, 1), rough=0.0):
    """Clear crystal. Dispersion splits highlights and caustics into color."""
    mat, n = material(name)
    b = n(
        "BsdfPrincipled",
        Base_Color=tint,
        Roughness=rough,
        IOR=ior,
        Transmission_Weight=1.0,
        Transmission_Dispersion_Scale=dispersion,
        Transmission_Dispersion_Abbe_Number=abbe,
        Thin_Film_Thickness=film,
        Thin_Film_IOR=1.33,
    )
    out = n("OutputMaterial", Surface=b)
    return mat


def area(name, size, power, loc, target=(0, 0, 0), color=(1, 1, 1), spread=180, shape="RECTANGLE"):
    light = bpy.data.lights.new(name, "AREA")
    light.shape = shape
    light.size, light.size_y = (size, size) if np.isscalar(size) else size
    light.energy = power
    light.color = color
    light.spread = radians(spread)
    ob = add(name, light, loc=loc)
    aim(ob, target)
    return ob


def aim(ob, target, roll=0.0):
    d = Vector(target) - Vector(ob.location)
    q = d.to_track_quat("-Z", "Y") @ Quaternion((0, 0, 1), roll)
    ob.rotation_mode = "QUATERNION"
    ob.rotation_quaternion = q


def camera(loc, target, lens=85, fstop=None, focus=None, roll=0.0):
    cam = bpy.data.cameras.new("Camera")
    cam.lens = lens
    cam.clip_start, cam.clip_end = 0.01, 1000
    ob = add("Camera", cam, loc=loc)
    aim(ob, target, roll)
    if fstop:
        cam.dof.use_dof = True
        cam.dof.aperture_fstop = fstop
        cam.dof.focus_distance = (Vector(focus or target) - Vector(loc)).length
    bpy.context.scene.camera = ob
    return ob


def still(path):
    """Write scene-linear half floats. The grade decides how they look."""
    r = bpy.context.scene.render
    r.filepath = str(path)
    r.image_settings.file_format = "OPEN_EXR"
    r.image_settings.color_mode = "RGB"
    r.image_settings.color_depth = "16"
    r.image_settings.exr_codec = "DWAA"
    bpy.ops.render.render(write_still=True)
