"""A tabletop window display for the price-comparison brief.

Render a wider, warmer view of the stock than the individual catalogue
photographs. The middle of the wallpaper will sit behind the native line.
The paper headroom is for the bilingual direction, never a painted UI.
"""
from pathlib import Path
import sys
from math import pi,cos,sin
import argparse

import bpy
from mathutils import Vector

HERE=Path(__file__).resolve().parent
sys.path.insert(0,str(HERE))
from lighting import model,kit,optics,ROOT


def display(width,samples):
    s=optics.studio(width,samples)
    s.render.image_settings.color_depth="8"
    s.cycles.max_bounces=13
    s.cycles.transmission_bounces=9
    s.view_settings.exposure=-.85
    # Push forward the small lights and set the tall reading lights
    # slightly behind the row. Bases sit flush on the same ground sheet.
    for i,(code,x,y,k,angle) in enumerate([
        (37,-10.76,3.3,2.11,.59),(49,-7.14,2.6,1.49,.41),
        (2,-4.15,1.6,1.137,-.42),(32,-1.44,1.7,.91,-.42),
        (17,.82,1.2,1.19,.32),(43,3.19,2.7,1.1,.69),(60,5.97,2.7,1.49,-.39),
        (24,9.98,1.2,2.12,-.85),
        (82,-9.57,-1.47,1.21,.34),(0,-6.61,-1.31,1.01,-.28),
        (75,-4.18,-.91,.62,.16),(30,-2.62,-1.7,.69,-.32),
        (11,-.91,-1.45,.58,.1),(39,.89,-1.43,.62,-.23),
        (5,2.49,-1.18,.65,.21),(70,4.18,-1.51,.85,.09),
        (56,6.48,-1.46,1.18,-.53),(89,9.42,-1.55,1.42,.32)]):
        group=kit.add(f"Window {i}",loc=(x,y,0),rot=(0,0,angle),scale=k)
        taken=set(s.objects)
        model(code)
        for ob in set(s.objects)-taken:
            ob.parent=group
    # Far wall and floor form one broad sweep to keep the window quiet.
    import numpy as np
    path=[(-50.,0),(4.,0)]
    for a in np.linspace(0.,pi*.5,75):
        path.append((5.+4.*sin(a),4.-4.*cos(a)))
    path.append((9.,60.))
    points=[(x,y,z) for y,z in path for x in (-70,70)]
    faces=[(i,i+1,i+3,i+2) for i in range(0,len(points)-2,2)]
    floor=kit.paint("Cream",kit.srgb("fae5ce"),.29,.33,.24)
    kit.add("Sweep",kit.mesh("Floor",points,faces),mat=floor)
    kit.area("Key",(10,4),1380,(-7,-4,9),(0,0,2.4),(1.,.94,.83))
    kit.sun((.83,-.6,2.4),.41,9,(1.,.96,.88))
    kit.area("Secondary",(11,3),925,(10,-2,7),(3,1,2.),(.78,.91,1.))
    kit.area("Rim",(17,1.4),1280,(1,7,8),(0,0,2.),(1.,.82,.62))
    optics.camera(s,8,(0,0,4.69),20.8)
    s.camera.data.dof.use_dof=True
    s.camera.data.dof.focus_distance=(s.camera.location-Vector((0,0,1.5))).length
    s.camera.data.dof.aperture_fstop=2.3
    return s


if __name__=="__main__":
    p=argparse.ArgumentParser()
    p.add_argument("set",choices=["window"])
    p.add_argument("--trial",action="store_true")
    args=p.parse_args(sys.argv[sys.argv.index("--")+1:])
    folder=ROOT/".cache/hands/rooms"
    folder.mkdir(exist_ok=True,parents=True)
    scene=display(1152,27) if args.trial else display(3840,174)
    scene.render.filepath=str(folder/("window.png" if args.trial else "buy.png"))
    bpy.ops.render.render(write_still=True)
