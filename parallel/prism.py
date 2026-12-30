"""Overture with the product's glass shape on a continuous curved dolly.

Two linked meshes per arrow, a polished shell with real transmission and
a floating color filter. Independent spin and parallax come from the world
positions. There are no billboards or image warps. The center is left open
for the two localized optical title passes. Run in background Blender.
"""
import argparse
from math import pi, sin, cos
from pathlib import Path
import sys

import bpy
import numpy as np

ROOT=Path(__file__).resolve().parents[1]
sys.path.insert(0,str(ROOT/"study"))
import optics
from optics import kit

PAIR=[
    ("00c6ff","4738ec"),("2be8ee","2576fc"),("ff8c78","e04c93"),("00bd9d","43ebed"),
    ("845bff","3346cd"),("ffae46","fa6378"),("24e6df","005aff"),("ffdb75","ed8a3f"),
    ("008df8","6b3be8"),("7257fd","f665d2"),("13cbda","0961d1"),("3dc6e4","2554e8")]


def ramp(t,a,b):
    u=np.clip((t-a)/(b-a),0.,1.)
    return u*u*u*(10.-15.*u+6.*u*u)


def build(width,samples,count):
    kit.CUTS.clear()
    s=optics.studio(width,samples)
    s.render.image_settings.color_depth="8"
    s.render.image_settings.compression=12
    s.render.use_persistent_data=True
    s.render.use_motion_blur=True
    s.render.motion_blur_shutter=.39
    s.render.fps=60
    s.cycles.use_animated_seed=False
    s.cycles.max_bounces=13
    s.cycles.transmission_bounces=11
    s.cycles.transparent_max_bounces=13
    s.cycles.diffuse_bounces=2
    s.cycles.adaptive_min_samples=min(24,max(samples//6,6))
    s.cycles.adaptive_threshold=.012
    s.view_settings.exposure=-.36
    optics.ground(False)
    # A soft edge ceiling appears in the side facets. Keep it outside
    # the field of view so a passing arrow can refract the next one.
    kit.area("Ice silk",(6.2,3.),282,(-9.,-5.,12.),(0.,0.,4.),(.55,.89,1.))
    kit.area("Pink satin",(1.4,6.),173,(7.,4.,13.),(0.,0.,3.),(1.,.65,.87))
    kit.sun((-1.,1.,2.5),.56,8,(.97,.98,1.))
    optics.camera(s,90,(0.,0.,4.3),18.0)
    cam=s.camera
    cam.data.lens=65.
    cam.data.dof.use_dof=True
    cam.data.dof.aperture_fstop=.64
    cam.data.dof.aperture_blades=8
    t=np.arange(-1,count+1,dtype=float)
    # Aim precisely at the card's live aperture. The camera steps back
    # through the first three clusters, turns and then follows the last
    # blue arrow to the start of the next cue.
    z=36.80-.042*t-5.4*ramp(t,73,107)
    q=kit.mul(kit.quat("z",.119*(1.-ramp(t,0,53))-.10*ramp(t,80,111)),
              kit.quat("y",.066*np.sin(t*.047)),kit.quat("x",.087*np.sin(t*.071)))
    kit.pose(cam,kit.turn(q,np.column_stack((0*t,0*t,z-4.3)))+[0,0,4.3],q)
    kit.bake(cam.data,"dof.focus_distance",z-6.25-6.2*ramp(t,74,108)-11.1*(1-ramp(t,-9,29)))
    outer=np.load(optics.OTHER/".cache/mesh/pointer.npz")
    inner=np.load(optics.OTHER/".cache/mesh/core.npz")
    shell=kit.mesh("Cut shell",outer["v"],outer["f"],outer["n"])
    heart=kit.mesh("Suspended foil",inner["v"],inner["f"],inner["n"])
    materials=[]
    for j,(a,b) in enumerate(PAIR):
        mat,n=kit.material("Crown "+str(j))
        xy=n("SeparateXYZ",Vector=n("TexCoord").outputs["Generated"])
        x,y=xy.outputs[:2]
        v=n.math("ADD",n.math("MULTIPLY",x,.54),n.math("MULTIPLY",y,.46))
        one,two=kit.srgb(a),kit.srgb(b)
        tint=n.ramp(v,[(0,one),(.85,two),(1.,one)])
        glass=kit.crystal(n,ior=1.481,abbe=17.,tint=n.blend(tint,(.99,.995,1.),.67),
                          rough=.012,film=220.+17.*j)
        n.surface(glass)
        foil,p=kit.material("Iris "+str(j))
        xy=p("SeparateXYZ",Vector=p("TexCoord").outputs["Generated"])
        x,y=xy.outputs[:2]
        v=p.math("ADD",p.math("MULTIPLY",x,.35),p.math("MULTIPLY",y,-.65))
        tint=p.ramp(p.math("ADD",v,.65),[(0,one),(.26,one),(.59,two),(1.,one)])
        p.surface(p("MixShader",Fac=.115,i1=p("BsdfTransparent",Color=p.blend(tint,(1.,1.,1.),.32)),
                  i2=p("Emission",Color=tint,Strength=1.27)))
        materials.append((mat,foil))

    rng=np.random.default_rng(578795)
    # Phyllotactic phase breaks up regular spacing in the far field.
    # The front ring has hand-selected bearings so the foreground hands
    # can enter without colliding over the lettering.
    for i in range(173):
        if i<9:
            angle=[.27,.862,1.71,2.297,3.017,3.835,4.35,5.145,5.85][i]
            dist=[5.97,5.51,4.89,5.88,5.80,6.38,4.98,5.28,5.84][i]
            altitude=rng.uniform(6.8,9.97)
            span=rng.uniform(1.85,2.85)
        else:
            angle=(i-9)*2.39996323
            altitude=rng.uniform(1.15,5.6)
            dist=2.98+((i-9)%41)*.104+rng.uniform(-.15,.21)
            span=(altitude*.12+.273)*rng.uniform(.67,1.27)
        # The negative aperture is an ellipse with the aspect ratio of
        # the wordmark. The lens and object rotation share no random cuts.
        rdir=angle+.0046*(t-49)+.36*ramp(t,74,111)
        radial=(.14+.86*ramp(t,-11.+rng.uniform(-5,6),24+rng.uniform(-4,5)))
        dist=dist*(1.+.0025*(t-54))*radial
        kick=ramp(t,72+rng.uniform(-5,12),109+rng.uniform(-3,6))
        x=dist*np.cos(rdir)*(1.64 if i>=9 else 1.29)
        y=dist*np.sin(rdir)*.894
        # Prevent the wordmark aperture narrowing at diagonal bearings.
        width=1.+(.13 if i>=9 else .037)*np.exp(-5.1*np.sin(rdir)**2)
        x*=width
        z=altitude+np.sin(.026*t+angle)*.46+kick*6.
        travel=kick*1.26
        x+=travel*(x+np.cos(angle)*3.3)
        y+=travel*(y+np.sin(angle)*2.3)
        k=span/25.9
        # The initial hero is close to the lens on its own orbit. Its
        # silhouette is already identifiable on the first frame.
        if i==0:
            gone=ramp(t,-1,23)
            x=x*gone-.128*(1.-gone)
            y=y*gone-.131*(1.-gone)
            z=z*gone+17.9*(1.-gone)
            k=k*gone+.159*(1.-gone)
        else:
            k=k*(.00005+.99995*ramp(t,1+rng.uniform(0,4),19+rng.uniform(-4,4)))
        face=pi/2+rdir+.67+.16*np.sin(.072*t+angle)-.05*t*.068
        if i==0:
            face=face*gone+.51*(1.-gone)
        roll=kit.mul(kit.quat("z",face),kit.quat("y",.64*np.sin(.034*t+i)),
                     kit.quat("x",.31*np.cos(.051*t+angle*2)+kick))
        mat,foil=materials[(i+(i//10)*3)%len(PAIR)]
        for obj,medium in [(shell,mat),(heart,foil)]:
            ob=kit.add("Flight "+str(i),obj,mat=medium)
            kit.pose(ob,np.column_stack((x,y,z)),roll,k)
    s.frame_start,s.frame_end=0,count-1
    return s


def main():
    parser=argparse.ArgumentParser()
    parser.add_argument("name",choices=["open"])
    parser.add_argument("--width",type=int,default=3840)
    parser.add_argument("--samples",type=int,default=112)
    parser.add_argument("--tag",default="master")
    parser.add_argument("--frames",type=str)
    opts=parser.parse_args(sys.argv[sys.argv.index("--")+1:])
    folder=ROOT/".cache/hands/prism"/opts.tag
    folder.mkdir(exist_ok=True,parents=True)
    count=100
    scene=build(opts.width,opts.samples,count)
    for i in (list(map(int,opts.frames.split(","))) if opts.frames else range(count)):
        path=folder/f"{i:03}.png"
        if path.exists():continue
        pending=path.with_suffix(".work.png")
        scene.frame_set(i)
        scene.render.filepath=str(pending)
        bpy.ops.render.render(write_still=True)
        pending.replace(path)


if __name__=="__main__":
    main()
