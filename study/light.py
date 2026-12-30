"""Desktop lighting tests for the bright code shot and the real editor.

Prepare a small reflected studio in linear light. Transmitted light on
the ground comes from tracing the supplied pointer mesh at the actual
pose below, independently of the renderer seen by the camera.
"""
from pathlib import Path
import argparse
import json
import os
import re
import subprocess
import sys

import numpy as np
import OpenEXR
from PIL import Image, ImageDraw, ImageFont
from scipy.spatial.transform import Rotation

ROOT = Path(__file__).resolve().parents[1]
OTHER = Path(os.environ.get("CYBERHAND_HAND", ROOT.parent/"promo-film"))
OUT = ROOT/".cache"/"optics"


def exr(name, rgba):
    data = np.ascontiguousarray(rgba[:, :, :3], dtype=np.float16)
    OpenEXR.File({"type": OpenEXR.scanlineimage}, {"RGB": data}).write(str(OUT/name))


def light_tent():
    """Window banks are reflected by the solid, never painted on its rim."""
    cols, rows = 3072, 1536
    az = (np.arange(cols, dtype="f4")[None,:]+.5)*2*np.pi/cols-np.pi
    elev = (.5-(np.arange(rows, dtype="f4")[:,None]+.5)/rows)*np.pi
    cos = np.cos(elev)
    x, y, z = cos*np.cos(az), cos*np.sin(az), np.sin(elev)
    hdr = np.full((rows, cols, 3), [.021, .04, .09], dtype="f4")
    # Short white kicker, two banks of colored silks, dark flags between
    # them. Each strip is a rectangle in its own local tangent plane.
    def panel(axis, width, height, color, rot=0., softness=.1):
        n = np.array(axis, dtype="f4")
        n /= np.linalg.norm(n)
        u = np.cross(n,[0., 0., 1.]).astype("f4")
        u /= np.linalg.norm(u)
        v = np.cross(u,n)
        r = np.cos(rot)*u + np.sin(rot)*v
        q = np.cross(r,n)
        def dot(a):
            return x*a[0]+y*a[1]+z*a[2]
        d = dot(n)
        a = np.abs(dot(r))/np.maximum(.001,d)/width
        b = np.abs(dot(q))/np.maximum(.001,d)/height
        gain = np.clip((1-np.maximum(a,b))/softness,0,1)
        hdr[:] += np.where(d>0,gain*gain*(3-2*gain),0)[:,:,None]*np.array(color,"f4")

    panel((-.7,-1,.28), .76, .86, (.5,2.8,4.4), .25,.8)
    panel((-.85,-.9,.3), .07, 1.9, (5.4,8.2,9.6), .15,.21)
    panel((-.8,.6,.26), .29, 1.48, (.14,.8,2.9), .44,.54)
    panel((-.76,.2,.92), .73, .16, (10,11,12), -.33)
    panel((.4,.48,.98), .89, .29, (1.4,2,2.5), .36,.8)
    panel((.8,.29,.33), .44, 1.22, (1.48,.62,3.6), -.23,.49)
    panel((.83,.38,.65), .065, 1.73, (7,6,7.8), -.23)
    panel((.02,.88,.22), .49, .68, (5,2.2,1.4), -.35,.8)
    panel((.8,-.64,.25), .8, .47, (.21,.55,1.5), -.11,.9)
    panel((.61,-.66,.61), 1.4, .035, (6,8.2,10.5), -.26)
    panel((.2,-.39,.9), 1.95, .11, (2.4,2.6,3.1), .74,.5)
    exr("studio.exr", hdr)


def source_ink():
    """Use real consecutive lines in the optical insert. The camera lands on
    the opaque contact at the end of Shape::draw, leaving unrelated lines
    at their natural positions even where the perspective crops them.
    """
    from native import REV
    src = subprocess.check_output(
        ["git","show",REV+":crates/harness/src/pointer.rs"], cwd=ROOT
    ).decode().splitlines()
    anchor = "blend([0, 0], rgba(PEARL, 1.));"
    line = next(i for i,s in enumerate(src) if s.strip()==anchor)
    if line != 123:
        raise RuntimeError("Check the physical line number before photographing the code")
    w, h, x, y = 8192, 4608, 4096, 2304
    img = Image.new("RGB",(w,h),"white")
    draw = ImageDraw.Draw(img)
    directory = Path(os.getenv("WINDIR","C:/Windows"))/"Fonts"
    normal = ImageFont.truetype(str(directory/"consola.ttf"), 199)
    heavy = ImageFont.truetype(str(directory/"consolab.ttf"), 199)
    unit = normal.getlength("0")
    origin = x-(len("        blend([0, ")+.5)*unit
    for i in range(line-7,line+8):
        baseline = y+301*(i-line)
        actual = i==line
        for match in re.finditer(r"\w+|[^\s\w]",src[i]):
            token = match[0]
            color = "#455771" if actual else "#75879c"
            if token in ("blend","rgba","draw"):
                color = "#2849af" if actual else "#4c719e"
            elif token.isnumeric():
                color = "#941f78" if actual else "#99609e"
            elif token=="PEARL":
                color = "#00788e"
            elif not actual and src[i].strip().startswith("//"):
                color = "#869aaf"
            draw.text((origin+match.start()*unit,baseline),token,font=heavy if actual else normal,
                      fill=color,anchor="ls")
    img.save(OUT/"contact.png")


def caustic(count, code, closing=False):
    # Reuse the earlier film's photon integration and the measured outline.
    # The old checkout stays read-only. Use new lights, position and scale.
    sys.path.insert(0, str(OTHER/"film"))
    from caustic import Tracer
    center = (2.73,-.01,.92) if not code else (2.73,-.01,.945)
    angles = [8., -6., 28.] if not code else [-21.,-4.,29.]
    if closing:
        # Front elevation of the actual model. The off-axis studioprop
        # cast a shadow in the wrong place for the end of the wall pull.
        center=(0.,0.,.56)
        angles=[0.,0.,30.]
    size = .168
    matrix = np.eye(4)
    matrix[:3,:3] = Rotation.from_euler("xyz", angles, degrees=True).as_matrix()*size
    matrix[:3,3] = center
    model = np.load(OTHER/".cache"/"mesh"/"pointer.npz")
    lowest = (model["v"] @ matrix[:3,:3].T)[:,2].min()+center[2]
    if lowest < 0:
        raise ValueError("Pointer intersects the paper")
    print("Minimum clearance", round(lowest,3), flush=True)
    sun = np.array([-1,.82,1.64])
    sun /= np.linalg.norm(sun)
    energy, aperture, distance = 2.18, 1.9, 400.
    info = dict(matrix=matrix.tolist(), sun=sun.tolist(), energy=energy, aperture=aperture,
                ior=1.468, abbe=18, receiving_half=4.6, receiver=[3,-.62,0])
    key = "code" if code else "pose"
    if closing:
        key="closing"
        info["receiver"]=[.34,-.36,0]
    (OUT/(key+".json")).write_text(json.dumps(info,indent=2), encoding="utf-8")
    h = info["receiving_half"]
    tracer = Tracer(size=2048, ior=info["ior"], abbe=info["abbe"])
    # The laminate is cyan toward the left edge and violet at the
    # opposite wing. A soft termination leaves a strip of clear glass.
    field = model["field"]
    xx = model["x0"]+np.arange(field.shape[1])[None,:]*model["step"]
    yy = model["y0"]+np.arange(field.shape[0])[:,None]*model["step"]
    u = .45+.58*(xx/19.1-(yy-.4)/25.9)
    spectrum = [(0.,(.05,.45,.97)),(.23,(.012,.91,1.)),(.47,(.046,.25,1.)),
                (.78,(.65,.164,.94)),(1.,(.96,.26,.7))]
    color = [np.interp(u,[i[0] for i in spectrum],[i[1][c] for i in spectrum]) for c in range(3)]
    pigment = np.dstack([*color,.77*np.clip((field-.2)/1.4,0,1)]).astype("f4")
    tracer.tint = tracer.gl.texture(pigment.shape[1::-1],4,pigment.tobytes(),dtype="f4")
    tracer.tint.repeat_x = tracer.tint.repeat_y = False
    light = tracer.trace(matrix, sun*distance, distance*np.tan(np.radians(aperture/2)),
                         energy*distance**2, info["receiver"], (h,0,0), (0,h,0),
                         photons=count, soul=1., blur=1.)
    exr(key+"-focus.exr", light[::-1])


if __name__=="__main__":
    p=argparse.ArgumentParser()
    p.add_argument("--photons", type=int, default=48000000)
    p.add_argument("--pose-only", action="store_true")
    p.add_argument("--code", action="store_true")
    p.add_argument("--closing", action="store_true")
    args=p.parse_args()
    OUT.mkdir(exist_ok=True, parents=True)
    if not args.pose_only:
        light_tent()
    if args.code:
        source_ink()
    caustic(args.photons, args.code, args.closing)
