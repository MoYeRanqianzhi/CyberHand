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
