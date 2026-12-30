"""Cover photography with the same core, glass shell and camera as the film.

The central pointer has the full photon-map footprint of the product
close-up. Smaller hands hover high enough to light one another without
crossing its shadow. Place each pair in world coordinates by projecting
back from a design location on the 16:9 frame onto its own height.
"""
import argparse
from math import sin,cos,pi
from pathlib import Path
import sys

import bpy
import numpy as np
from mathutils import Vector

HERE=Path(__file__).resolve().parent
sys.path.insert(0,str(HERE))
import prism
from prism import optics,kit


def pendant(j,a,b):
    bright,deep=kit.srgb(a),kit.srgb(b)
    jacket,n=kit.material("Lead crystal "+str(j))
    x,y,_=n("SeparateXYZ",Vector=n("TexCoord").outputs["Generated"]).outputs[:3]
    w=n.math("ADD",n.math("MULTIPLY",x,.53),n.math("MULTIPLY",y,.47))
    hue=n.ramp(w,[(0,bright),(.58,deep),(1.,bright)])
    n.surface(kit.crystal(n,ior=1.488,abbe=18.,tint=n.blend(hue,(.97,.99,1.),.62),
                          rough=.012,film=266+9*j))
    foil,m=kit.material("Opal "+str(j))
    x,y,_=m("SeparateXYZ",Vector=m("TexCoord").outputs["Generated"]).outputs[:3]
    t=m.math("ADD",m.math("MULTIPLY",x,.52),m.math("MULTIPLY",y,-.48))
    hue=m.ramp(m.math("ADD",t,.58),[(0,bright),(.175,bright),(.73,deep),(1.,bright)])
    m.surface(m("MixShader",Fac=.122,i1=m("BsdfTransparent",Color=m.blend(hue,(1.,1.,1.),.256)),
                  i2=m("Emission",Color=hue,Strength=1.39)))
    return jacket,foil


def paths(kind):
    # Camera fractions measured from the top left. Keep a clear opening
    # for the headline; changes in orientation are physical, not UV warps.
    rand=np.random.default_rng(1994).uniform
    taken=[]
    order=(0,1,2,3,4,5)
    for j in order:
        count=(19,17,24,23,26,30)[j]
        for i in range(count):
            u=max(0.,min(1.,(i+rand(-.093,.11))/(count-1)))
            if kind=="stream":
                # Concentric paths fan out from the tip. Two are on
                # the horizon, three climb into the near lower corner.
                if j in (0,3):
                    x=.612+u*.48
                    y=.187+.061*(j==3)+.46*u**1.44-.24*sin(pi*u)
                    tilt=.08+.83*u
                else:
                    x=.606+(.11+.098*j)*u**1.73-.269*sin(u*pi*.92)
                    y=.182+.85*u+.068*(j-2.5)*sin(pi*u)
                    if .235<y<.682:x+=.607-.358*(u-.68)**2-x
                    if j==2:x-=.177*max(0.,u-.71)**.83
                    if j==4:x+=.126*sin(3*u)
                    tilt=.07+.66*u
                size=(.018+.105*u*u)*(1.32-.128*j)
                twist=.518+tilt*.42
            else:
                # A pair of arcs in the same direction as the hero. The
                # closest arrows are almost out of frame and filaments
                # farther back are still catching the rim of the lens.
                x=1.043-1.17*u+.118*cos(.45*j+u*2.98)
                if j in (0,2,5):
                    y=.024+.029*j+.103*cos(4.4*u+2.)+.14*sin(9.5*u+.81)
                    y+=.017*cos(u*8.4+j)
                else:
                    y=.803+.036*j+.102*sin(7.8*u-.43)
                    y+=.057*cos(9.8*u+j*.21)
                x+=rand(-.0075,.0075)
                y+=rand(-.014,.014)
                depth=(.104-.0128*j)
                size=(depth+.0165*sin(u*6.81))*(1.31-.61*u)
                twist=.484+.281*sin(u*8.1+j*.279)
            if .574<x<.911 and .149<y<.841:continue
            if x<.573 and .235<y<.721 and x>.02:continue
            if x<-.08 or x>1.086 or y<-.071 or y>1.06:continue
            if any(((x-ox)*1.78)**2+(y-oy)**2<(.484*(size+sz))**2
                   for ox,oy,sz in taken):continue
            taken.append((x,y,size))
            h=rand(.28,1.053)+.187*j
            yield x,y,h,size,(rand(-.51,.54),rand(-.476,.526),twist),(i+4*j)%len(prism.PAIR)


def stage(width,samples,kind):
    kit.CUTS.clear()
    scene=optics.studio(width,samples)
    scene.cycles.adaptive_threshold=.007 if width>=3840 else .018
    scene.cycles.max_bounces=18
    scene.cycles.transmission_bounces=16
    scene.view_settings.exposure=-.345
    optics.ground(True)
    optics.macro()
    optics.camera(scene,79,(.129,.01,.79),11.81)
    camera=scene.camera
    eye=camera.location.copy()
    view=camera.rotation_quaternion.copy()
    axis=view@Vector((0,0,-1))
    plane=11.81*camera.data.lens/36.
    camera.data.dof.use_dof=True
    camera.data.dof.focus_distance=plane-.157
    camera.data.dof.aperture_fstop=.57
    camera.data.dof.aperture_blades=9
    # Use linked instances, reserving unique ray tracing geometry for
    # the two optical interfaces already sitting on the stage.
    outer=bpy.data.objects["Pointer"].data
    inner=bpy.data.objects["Core"].data
    colors=[pendant(i,a,b) for i,(a,b) in enumerate(prism.PAIR)]
    for j,(x,y,h,sz,rot,k) in enumerate(paths(kind)):
        ray=axis*plane+view@Vector(((x-.5)*11.81,(.5-y)*11.81*9/16,0.))
        pos=eye+(h-eye.z)/ray.z*ray
        size=sz*11.81*9/16/25.89
        for obj,mat in zip((outer,inner),colors[k],strict=True):
            kit.add("Flight "+str(j),obj,loc=pos,rot=rot,scale=size,mat=mat)
    kit.area("Daybreak",(4.93,.42),118,(-4.,-3.,7.),(2.,0.,1.),(.52,.94,1.))
    kit.area("Fill",(.21,5.03),67,(8.,2.,6.),(1.,0.,.71),(1.,.49,.38))
    return scene


if __name__=="__main__":
    p=argparse.ArgumentParser()
    p.add_argument("kind",choices=["orbit","stream"])
    p.add_argument("--width",type=int,default=5760)
    p.add_argument("--samples",type=int,default=384)
    p.add_argument("--tag",default="print")
    opts=p.parse_args(sys.argv[sys.argv.index("--")+1:])
    dest=HERE.parent/".cache"/"hands"/"cover"/opts.tag
    dest.mkdir(parents=True,exist_ok=True)
    s=stage(opts.width,opts.samples,opts.kind)
    tmp=dest/(opts.kind+".work.png")
    s.render.filepath=str(tmp)
    bpy.ops.render.render(write_still=True)
    tmp.replace(dest/(opts.kind+".png"))
