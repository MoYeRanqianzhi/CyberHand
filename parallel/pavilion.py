"""The launch opener. A kinetic fan of bent dichroic blades in sunlight.

Run from background Blender. This shot is a physical prop, not a title;
the language-specific lettering belongs to the projector. Each lamella
has a changing cross-section, convex bevels and broad front/back faces.
Light passes through the bevels onto the other leaves and the ground.
"""
from pathlib import Path
import sys
import argparse
from math import pi,sin,cos
import bpy
import numpy as np

ROOT=Path(__file__).resolve().parents[1]
sys.path.insert(0,str(ROOT/"parallel"))
from prism import kit,optics,ramp


def vane():
    # Rounded rectangular sweep. Each leaf follows a shallow S and twists
    # around its long axis like an individually ground optical lamella.
    pts,faces=[],[]
    profile=[]
    for j in range(4):
        t=j*pi/2
        a,b=[(1,1),(-1,1),(-1,-1),(1,-1)][j]
        for u in np.linspace(t,t+pi/2,8):
            profile.append((a*.866+.134*cos(u),b*.345+.655*sin(u)))
    n=len(profile)
    for j,t in enumerate(np.linspace(0.,1.,65)):
        angle=-.20+.76*t-.192*sin(t*2*pi)
        w=.235+.66*sin(t*pi)**.74
        thick=.011+.025*sin(t*pi)**.49+.021*t
        # The ends taper through a spherical profile with a flat tangent.
        cap=.035+min(1.,(min(t,1.-t)*12.)**.42)*.965
        for i,(u,v) in enumerate(profile):
            q=w*u*cap
            z=v*thick*cap
            pts.append([.86+t*3.86,q*cos(angle)-z*sin(angle)+.45*sin(t*pi),
                     q*sin(angle)+z*cos(angle)+.39*sin(1.54*pi*t)])
            if j>0:
                a=(j-1)*n+i
                b=(j-1)*n+(i+1)%n
                faces.append((a,b,b+n,a+n))
    # Quads across the flat centre of the small rounded ends.
    for off in (0,64*n):
        for i in range(n//2-1):
            f=[off+i,off+i+1,off+n-2-i,off+n-1-i]
            faces.append(f if off else f[::-1])
    return kit.mesh("Milled ribbon",pts,faces)


def make(width,samples):
    kit.CUTS.clear()
    s=optics.studio(width,samples)
    s.render.image_settings.color_depth="8"
    s.render.image_settings.compression=12
    s.render.use_persistent_data=True
    s.render.fps=60
    s.render.use_motion_blur=True
    s.render.motion_blur_shutter=.403
    s.cycles.max_bounces=14
    s.cycles.transmission_bounces=12
    s.cycles.glossy_bounces=8
    s.cycles.diffuse_bounces=2
    s.cycles.adaptive_threshold=.009
    s.cycles.adaptive_min_samples=max(8,min(34,samples//5))
    s.view_settings.exposure=-.49
    optics.ground(False)
    kit.sun((-.44,1.,2.),.73,9,(1.,.98,.91))
    kit.area("Ribbon box",(1.,9.),417,(-6.,-5.,11.),(0.,0.,3.),(.47,.85,1.))
    kit.area("Sunset",(3.8,6.),388,(9.,.21,12.),(0.,0.,3.),(1.,.74,.51))
    kit.area("Shell light",(1.2,3.),163,(-3.,5.,9.),(0.,0.,3.),(.87,.71,1.))
    t=np.arange(-1,151,dtype=float)
    # Start amongst the blades and expose an open centre at the end.
    container=kit.add("Iris")
    k=ramp(t,-18,131)
    angles=kit.mul(kit.quat("z",.35+.47*k+.002*t),
                   kit.quat("y",.23-.67*k),kit.quat("x",.42-.43*k))
    kit.pose(container,np.column_stack((3.91+0*t,.01+0*t,4.6+0*t)),angles)
    data=vane()
    colors=[(0,"0975f7"),(.15,"2ee3da"),(.32,"44a8f8"),(.45,"5835e7"),
            (.57,"a044ec"),(.69,"f8729d"),(.74,"fe9747"),(.81,"ffb759"),
            (.88,"38c3e9"),(1.,"0975f7")]
    palettes=[]
    for index in range(30):
        a=index/30.
        values=[kit.srgb(x[1]) for x in colors]
        c=np.array([np.interp(a,[v[0] for v in colors],[y[j] for y in values]) for j in range(3)])
        mat,n=kit.material("Iridescence "+str(index))
        pos=n("SeparateXYZ",Vector=n("TexCoord").outputs["Generated"])
        x,y,z=pos.outputs[:3]
        color=n.ramp(x,[(0,tuple(c*.58+.06)),(.39,tuple(c*.72+.20)),(.96,tuple(c*.82+.17)),(1.,(.89,.94,.97))])
        tint=n.blend(color,(.96,.99,1.),.36)
        lens=kit.crystal(n,ior=1.46,abbe=21.,tint=tint,rough=.023,film=180.+(index%5)*82.)
        silk=n("BsdfPrincipled",Base_Color=color,Metallic=.39,Coat_Weight=.63,
               Emission_Color=tuple(c*.92+.039),Emission_Strength=.57,
               Roughness=.175,Coat_Roughness=.076)
        n.surface(n("MixShader",Fac=.273,i1=lens,i2=silk))
        palettes.append(mat)
    for i in range(90):
        a=i*2*pi/90
        leaf=kit.add(f"Prism {i}",data,mat=palettes[i//3],parent=container)
        theta=a+.051*np.sin(a*2.+t*.024)
        weight=.76+.21*np.sin(3*a+.024*t)+.041*np.sin(5*a-.026*t)
        bank=.10+.265*np.cos(3*a+.025*t)-.47*(1-k)
        spin=.775+.189*np.sin(a*3.+.043*t)
        q=kit.mul(kit.quat("z",theta),kit.quat("y",bank),kit.quat("x",spin))
        kit.pose(leaf,q=q,scale=weight)
    optics.camera(s,90,(0,0,0),17.)
    c=s.camera
    c.data.lens=71.
    c.data.dof.use_dof=True
    c.data.dof.aperture_fstop=1.5
    c.data.dof.aperture_blades=9
    h=ramp(t,-17,127)
    follow=ramp(t,9,134)
    q=kit.mul(kit.quat("z",-.32+.32*h),kit.quat("x",.53-.57*h),kit.quat("y",.23-.31*h))
    distance=9.98+h*24.69
    target=np.column_stack((5.655-5.655*follow,1.94*(1-h),4.61+.17*np.sin(t*.03)))
    kit.pose(c,target+kit.turn(q,np.column_stack((0*t,0*t,distance))),q)
    kit.bake(c.data,"dof.focus_distance",distance-.85*(1-h))
    s.frame_start=0
    s.frame_end=149
    return s


if __name__=="__main__":
    p=argparse.ArgumentParser()
    p.add_argument("roll",choices=["iris"])
    p.add_argument("--width",type=int,default=3840)
    p.add_argument("--samples",type=int,default=144)
    p.add_argument("--frames",type=str)
    p.add_argument("--tag",default="master")
    a=p.parse_args(sys.argv[sys.argv.index("--")+1:])
    folder=ROOT/".cache/hands/iris"/a.tag
    folder.mkdir(exist_ok=True,parents=True)
    scene=make(a.width,a.samples)
    for i in list(map(int,a.frames.split(","))) if a.frames else range(150):
        f=folder/f"{i:03}.png"
        if f.exists():continue
        part=f.with_suffix(".work.png")
        scene.frame_set(i)
        scene.render.filepath=str(part)
        bpy.ops.render.render(write_still=True)
        part.replace(f)
