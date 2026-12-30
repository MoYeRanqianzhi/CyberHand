"""Render the long take inserts inside Blender, one real camera ray per sample.

Keep both contact points fixed on the paper. A move of the camera exposes
different facets in the glass, so we can keep the photon map (which depends
on the light and prop, never the eye) for the whole shot. The two languages
share these negatives. No delivery type gets baked into a reflection.
"""
from pathlib import Path
import argparse
import math
import sys

import bpy
import numpy as np
from mathutils import Matrix, Vector

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "study"))
import optics
from optics import kit

CACHE = ROOT / ".cache" / "launch" / "optical"
LENGTH = {"code": 225, "glass": 225, "eight": 338, "duet": 450, "closing": 405}


def ease(t):
    t = max(0., min(1., t))
    return t*t*t*(10.+t*(-15.+6.*t))


def move(t, keys):
    """Interpolate measured lens positions with cubic tangents.

    A simple ease per key would brake at intermediate positions. These
    timings preserve a continuous dolly through the middle of a move.
    """
    values = np.array(keys, dtype=float)
    ts, ps = values[:, 0], values[:, 1:]
    i = max(0, min(len(ts)-2, np.searchsorted(ts, t, side="right")-1))
    tangents = np.gradient(ps, ts, axis=0)
    dt = ts[i+1]-ts[i]
    f = (t-ts[i])/dt
    return (ps[i]*(1-f)**2*(1+2*f) + ps[i+1]*f*f*(3-2*f)
            +dt*f*(1-f)*((1-f)*tangents[i]-f*tangents[i+1]))


def on_set(name, t):
    if name == "code":
        # Start low and close to the actual contact, swing above PEARL,
        # peel the light off the page and follow the code to the editor.
        x, y, z, span, elev, yaw, roll, aperture, focus_z = move(t, [
            (0., 1.65, 1.65, .27, 2.98, 31., -20., -13., .31, .35),
            (.27, 1.94, 1.98, .06, 4.08, 43., -8., -10., .32, .07),
            (.62, 2.09, 2.125, 0., 4.48, 50., 0., -8., .35, .035),
            (.89, 2.12, 2.158, 0., 4.82, 56., 4., -6., .46, .035),
            (1., 2.13, 2.21, 0., 5.50, 62., 6., -3., .61, .035),
        ])
        target = (1.92, 2.24, focus_z)
    elif name == "glass":
        # Framing at 66% matches the approved still. Ease the camera rather
        # than the type into that composition, then keep moving gently.
        x, y, z, span, elev, yaw, roll, aperture = move(t, [
            (0., 2.25, -.12, .75, 6.05, 41., -24., -5., 1.05),
            (.22, 1.04, -.02, .69, 9.42, 58., -11., -2.8, 1.35),
            (.48, .07, 0., .61, 11.18, 68., -3., -.8, 2.1),
            (.66, 0., 0., .60, 11.4, 71., 0., 0., 2.55),
            (1., -.08, .0, .60, 11.78, 75., 6., 1., 2.82),
        ])
        target = (2.73, 0., .96)
    elif name == "eight":
        import loop
        x,y,z,span,elev,yaw,roll,aperture,target = loop.track(t,move)
    elif name == "duet":
        import duet
        x,y,z,span,elev,yaw,roll,aperture,target = duet.track(t,move)
    else:
        raise KeyError(name)
    # Local roll is independent of the azimuth of the orbit. This avoids
    # flipping the lens when the eye travels through a top-down position.
    az = Matrix.Rotation(math.radians(yaw), 4, "Z")
    tilt = Matrix.Rotation(math.radians(90.-elev), 4, "X")
    bank = Matrix.Rotation(math.radians(roll-yaw), 4, "Z")
    orientation = (az @ tilt @ bank).to_quaternion()
    offset = az @ tilt @ Vector((0., 0., span*92./36.))
    location = Vector((x, y, z)) + offset
    distance = (location-Vector(target)).dot(offset.normalized())
    return list(location), list(orientation), distance, aperture


def take(name, width, samples):
    kit.CUTS.clear()
    s = optics.studio(width, samples)
    s.render.fps = 60
    s.render.use_persistent_data = True
    s.render.use_motion_blur = True
    s.render.motion_blur_shutter = .42
    s.render.image_settings.color_depth = "8"
    s.render.image_settings.compression = 12
    s.cycles.use_animated_seed = False
    s.cycles.adaptive_min_samples = min(20, max(6, samples//6))
    s.cycles.adaptive_threshold = .013
    if name=="closing":
        sys.path.insert(0,str(ROOT/"launch"))
        import lockup
        return lockup.shoot(s,optics)
    if name in {"eight","duet"}:
        sys.path.insert(0, str(ROOT / "launch"))
        import loop, duet
        (loop if name=="eight" else duet).stage(LENGTH[name])
    else:
        optics.ground(True)
        optics.macro()
    optics.camera(s, 60, (0, 0, 0))
    cam = s.camera
    cam.data.dof.use_dof = True
    cam.data.dof.aperture_blades = 9
    n = LENGTH[name]
    vals = [on_set(name, j/(n-1)) for j in range(-1, n+1)]
    p, q, dist, aperture = (np.array(a) for a in zip(*vals))
    kit.pose(cam, p, q)
    kit.bake(cam.data, "dof.focus_distance", dist)
    kit.bake(cam.data, "dof.aperture_fstop", aperture)
    s.frame_start, s.frame_end = 0, n-1
    return s


def render():
    parser = argparse.ArgumentParser()
    parser.add_argument("shot", choices=LENGTH)
    parser.add_argument("--width", type=int, default=3840)
    parser.add_argument("--samples", type=int, default=96)
    parser.add_argument("--frames", help="comma separated frame numbers for proofing")
    parser.add_argument("--start", type=int, default=0)
    parser.add_argument("--stop", type=int)
    parser.add_argument("--tag", default="main")
    opts = parser.parse_args(sys.argv[sys.argv.index("--")+1:])
    directory = CACHE / opts.tag / opts.shot
    directory.mkdir(parents=True, exist_ok=True)
    s = take(opts.shot, opts.width, opts.samples)
    indices = (list(map(int, opts.frames.split(","))) if opts.frames else
               list(range(opts.start, opts.stop or LENGTH[opts.shot])))
    for index in indices:
        path = directory / f"{index:04}.png"
        if path.exists():
            continue
        s.frame_set(index)
        # Commit each still separately. An interrupted render resumes on the
        # missing frame without treating a truncated PNG as a successful take.
        temp = directory / (path.stem+".work.png")
        s.render.filepath = str(temp)
        bpy.ops.render.render(write_still=True)
        temp.replace(path)


if __name__ == "__main__":
    render()
