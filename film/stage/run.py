"""Entry point inside Blender.

blender -b --factory-startup --python film/stage/run.py -- SHOT LANG [options]
"""

import argparse
import importlib
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent))
from kit import *  # noqa: E402


def dump(stage):
    """Record what other programs need to know about the set: poses for the
    photon tracer and screen positions for labels."""
    out = CACHE / "caustic" / f"{stage.name}-{stage.lang}"
    out.mkdir(parents=True, exist_ok=True)
    poses = {r["name"]: [] for r in stage.rigs}
    for f in range(stage.length):
        stage.scene.frame_set(f)
        for r in stage.rigs:
            poses[r["name"]].append(np.array(r["ob"].matrix_world @ Matrix.Scale(UNIT, 4)))
    marks = getattr(stage, "anchors", {})
    if marks:
        from bpy_extras.object_utils import world_to_camera_view

        track = {key: [] for key in marks}
        for f in range(stage.length):
            stage.scene.frame_set(f)
            for key, (ob, point) in marks.items():
                x, y, _ = world_to_camera_view(stage.scene, stage.scene.camera, ob.matrix_world @ Vector(point))
                track[key].append((x, 1 - y))
        np.savez(CACHE / "cue" / f"anchors-{stage.name}-{stage.lang}.npz", **{k: np.array(v) for k, v in track.items()})
    for r in stage.rigs:
        np.savez(out / f"{r['name']}.npz", model=np.array(poses[r["name"]]),
                 **{k: r[k] for k in ("light", "strength", "center", "half", "angle", "solid", "soul", "photons")})


def contact(stage, step=3):
    """Find the glass that sinks into something solid.

    A surface cuts the bright lower edge off a pointer that dips into it. In
    motion that is easy to miss and it makes the whole thing look cheap. Two
    thousand points of every shell are taken into the space of every object
    that casts a shadow. Light, rings and curtains cast none and may be
    crossed. A few hits are meant: a pen in its own line, things in a box.
    """
    from mathutils.bvhtree import BVHTree

    def points(ob):
        v = np.empty(3 * len(ob.data.vertices), np.float32)
        ob.data.vertices.foreach_get("co", v)
        return v.reshape(-1, 3).astype(float)

    meshes = [o for o in bpy.data.objects if o.type == "MESH" and len(o.data.polygons)]
    glass = {o: points(o) for o in meshes if o.name.endswith(".Shell")}
    glass = {o: v[np.random.default_rng(1).choice(len(v), 2000, replace=False)] for o, v in glass.items()}
    solid, seen = {}, {}
    for o in meshes:
        if o.visible_shadow and not o.name.endswith((".Shell", ".Core", ".Bead")):
            key = o.data.name
            if key not in seen:
                v = points(o)
                seen[key] = v.min(0), v.max(0), BVHTree.FromPolygons(v.tolist(), [tuple(p.vertices) for p in o.data.polygons])
            solid[o] = seen[key]
    hits = {}
    for f in range(0, stage.length, step):
        stage.scene.frame_set(f)
        for ob, v in glass.items():
            m = np.array(ob.matrix_world)
            if ob.hide_render or abs(np.linalg.det(m[:3, :3])) < 1e-6:
                continue
            at = v @ m[:3, :3].T + m[:3, 3]
            for other, (low, high, tree) in solid.items():
                m = np.array(other.matrix_world)
                size = abs(np.linalg.det(m[:3, :3])) ** (1 / 3)
                if other.hide_render or size < 1e-2:
                    continue
                back = np.linalg.inv(m)
                p = at @ back[:3, :3].T + back[:3, 3]
                if high[2] - low[2] < 1e-4:  # a sheet: what lies below it
                    p = p[((p[:, :2] > low[:2]) & (p[:, :2] < high[:2])).all(1)]
                    deep = min(p[:, 2].max(), -p[:, 2].min()) * size if len(p) else 0
                else:
                    deep = 0
                    for q in p[((p > low) & (p < high)).all(1)]:
                        near, normal, _, gap = tree.find_nearest(q)
                        if (Vector(q) - near).dot(normal) < 0:
                            deep = max(deep, gap * size)
                if deep > 0.03:
                    hits.setdefault((ob.name[:-6], other.name), []).append((deep, f))
    for (a, b), found in sorted(hits.items(), key=lambda h: -max(h[1])[0]):
        deep, f = max(found)
        print(f"SHOT {stage.name} {stage.lang}: {a} sinks into {b} on {len(found) * step} frames from {found[0][1]} to {found[-1][1]}, deepest {deep:.2f} at {f}")
    print(f"SHOT {stage.name} {stage.lang}: {len(hits)} contacts between glass and solid things")


def missing(frames):
    """Blender paints a missing sequence frame magenta and carries on."""
    lost = []
    for img in bpy.data.images:
        if img.name.startswith("Pending"):
            lost.append("light that was never traced")
        elif img.source == "SEQUENCE":
            first = Path(bpy.path.abspath(img.filepath))
            last = img.get("last", 1 << 30)
            lost += [str(first.with_name(f"{min(f, last):04d}{first.suffix}")) for f in frames
                     if not first.with_name(f"{min(f, last):04d}{first.suffix}").exists()]
    return lost


if __name__ == "__main__":
    p = argparse.ArgumentParser()
    p.add_argument("shot")
    p.add_argument("lang")
    p.add_argument("--dump", action="store_true")
    p.add_argument("--contact", action="store_true")
    p.add_argument("--frames", default="")
    p.add_argument("--scale", type=int, default=100)
    p.add_argument("--samples", type=int, default=0)
    p.add_argument("--out", default="")
    a = p.parse_args(sys.argv[sys.argv.index("--") + 1 :])

    began = time.time()
    stage = Stage(a.shot, a.lang)
    importlib.import_module(a.shot).build(stage)
    if a.dump:
        dump(stage)
        print(f"SHOT {a.shot} {a.lang}: {len(stage.rigs)} caustic rigs in {time.time() - began:.1f}s")
        raise SystemExit
    if a.contact:
        contact(stage)
        raise SystemExit

    r = stage.scene.render
    r.resolution_percentage = a.scale
    c = stage.scene.cycles
    if a.samples:
        c.adaptive_min_samples = min(16, a.samples)
    r.image_settings.file_format = "OPEN_EXR"
    r.image_settings.color_mode = "RGB"
    r.image_settings.color_depth = "16"
    r.image_settings.exr_codec = "DWAA"
    out = Path(a.out or CACHE / "render" / f"{a.shot}-{a.lang}").resolve()
    out.mkdir(parents=True, exist_ok=True)
    frames = [int(x) for x in a.frames.split(",") if x] if "," in a.frames else None
    if frames is None:
        parts = [int(x) for x in a.frames.split(":")] if a.frames else []
        first, last, step = (parts + [stage.length, 1])[:3] if len(parts) == 1 else (parts + [1])[:3] if parts else (0, stage.length, 1)
        frames = range(first, last, step)
    lost = missing(frames)
    if lost:
        raise SystemExit(f"SHOT {a.shot} {a.lang}: Error, {len(lost)} images missing, first {lost[0]}")
    done = 0
    for f in frames:
        path = out / f"{f:04d}.exr"
        # A finished file means this frame survived an interrupted run.
        if path.exists() and path.stat().st_size:
            continue
        # After denoising, 64 samples differ from 128 by less than one level
        # in 255 and take half the time. Behind thick glass that is not
        # enough: small type smears and the edges fray.
        c.samples, c.adaptive_threshold = (a.samples, 0.03) if a.samples else (192, 0.012) if f in stage.close else (64, 0.03)
        stage.scene.frame_set(f)
        r.filepath = str(path.with_name(f"~{f:04d}.exr"))
        t0 = time.time()
        bpy.ops.render.render(write_still=True)
        Path(r.filepath).replace(path)
        done += 1
        print(f"FRAME {a.shot} {a.lang} {f} {time.time() - t0:.2f}s", flush=True)
    print(f"SHOT {a.shot} {a.lang}: {done} frames in {time.time() - began:.1f}s", flush=True)
