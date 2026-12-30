"""Original catalogue photography for the browser story, shot in Cycles.

Each listing indexes a volume, a finish and a studio snapshot. A palette
change is a new ray trace, so colored bounce reaches the luminous diffuser,
the anodized lip and the floor. The pictures contain no data or typography.
Run from Blender in background mode, passing -- catalog after the script.
"""
import argparse
from math import cos, pi, sin
from pathlib import Path
import sys

import bpy
import numpy as np
from mathutils import Vector

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0,str(ROOT/"study"))
import optics
from optics import kit

STORE = ROOT/".cache"/"hands"/"lamps"
COLORS = ["215ef2","e43723","ffb019","107f76","f77e9d","8050c6","c5dc38","ededed"]


def lathe(name, profile, material, ribs=0, depth=.012, offset=0):
    """Chaikin-round a radial profile with control points on the seam.

    Close the poles with a tiny hidden ring. The steepest flutes use 12
    angular samples per rib to keep the specular line continuous at 3K.
    A control point repeated three times retains a sharp shoulder.
    """
    p = np.asarray(profile,float)
    for _ in range(3):
        middle = (p[1:]+p[:-1])*.5
        p = np.vstack((p[0], np.stack(((p[:-1]+middle)*.5,
                                       (p[1:]+middle)*.5),axis=1).reshape(-1,2),p[-1]))
    p = p[np.r_[True,np.linalg.norm(np.diff(p,axis=0),axis=1)>1e-7]]
    theta = np.linspace(0,2*pi,max(256,ribs*12),endpoint=False)[None,:]
    r,z = np.maximum(p[:,0:1],.0001),p[:,1:2]
    if ribs:
        r = r*(1+depth*(np.cos(theta*ribs+offset*z)+.10*np.cos(theta*2*ribs+2*offset*z)))
    points = np.stack(np.broadcast_arrays(r*np.cos(theta),r*np.sin(theta),z),axis=-1)
    i = np.arange(points.shape[0]*points.shape[1]).reshape(points.shape[:2])
    k = np.roll(i,-1,axis=1)
    faces = np.stack((i[:-1],k[:-1],k[1:],i[1:]),axis=-1)
    return kit.add(name,kit.mesh(name,points.reshape(-1,3),faces.reshape(-1,4)),mat=material)


def disk(z, r, h, mat, b=.022):
    b=min(h*.42,r*.32,b)
    return lathe("Turned detail",[(0,z),(r-b,z),(r,z),(r,z+b),(r,z+h-b),
                                   (r,z+h),(r-b,z+h),(0,z+h)],mat)


def oval(z,r,h,mat,x=0,y=0):
    return kit.add("Opaline",kit.ball("Satin",1.,64),loc=(x,y,z),
                   scale=(r,r,h),mat=mat)


def bent(points,r,mat):
    p = np.array(points)
    for _ in range(4):
        middle = (p[1:]+p[:-1])*.5
        p = np.vstack((p[0],np.stack(((p[:-1]+middle)*.5,
                                     (p[1:]+middle)*.5),axis=1).reshape(-1,3),p[-1]))
    return kit.add("Arm",kit.tube("Arm",p,r,32,caps=6),mat=mat)


def model(code):
    style,finish = code//8,code%8
    dye = kit.srgb(COLORS[finish])
    satin = kit.paint("Lacquer",dye,.247,.46,.008,.36,.14)
    brass = kit.paint("Champagne",kit.srgb("ffcd8e"),.196,.4,0,.15,.94)
    steel = kit.paint("Chrome",kit.srgb("e2ecfa"),.134,.4,0,.20,.97)
    opal = kit.paint("Diffuser",(1.,.94,.81),.26,.4,.43,.26)
    warm = kit.paint("Porcelain",(1.,.96,.91),.32,.43,0,.12)
    metal = steel if style in [1,2,5,7,9,10] else brass
    mat,n = kit.material("Pressed colored glass")
    body = n("BsdfPrincipled",Base_Color=tuple(.66*x+.34 for x in dye),
             Transmission_Weight=.94, Roughness=.087, Metallic=.03, IOR=1.483,
             Coat_Weight=.34, Coat_Roughness=.055)
    n.surface(body)
    # Charge contacts and an insulated lower rim lift the visible lacquer
    # very slightly above the seamless paper on every model.
    floor = .45 if style in [1,3,7,10,11] else .57
    disk(.002,floor,.038,metal)
    if style==0:
        lathe("A bell of light",[(0,.03),(.59,.03),(.61,.055),(.55,.22),(.28,.65),
            (.19,1.13),(.191,1.53),(.26,1.63),(.26,1.68),(0,1.68)],satin)
        disk(1.58,.276,.093,brass)
        oval(1.88,1.12,.335,opal)
        lathe("Cap",[(0,1.88),(1.10,1.88),(1.16,1.87),(1.17,1.91),
                     (1.105,2.32),(.82,2.72),(.41,2.87),(0,2.91)],satin)
        disk(1.866,1.142,.027,metal)
        disk(2.90,.079,.031,metal)
    elif style==1:
        disk(.035,.51,.13,satin,.06)
        disk(.15,.085,1.51,metal)
        for j in range(3):
            z=1.48+j*.402
            r=1.18-.132*j
            oval(z-.016,r*.85,.16,opal)
            lathe("Louvre",[(0,z),(r-.05,z),(r,z+.01),(r,z+.049),
                    (r*.58,z+.375),(0,z+.435)],satin)
        disk(2.698,.173,.092,metal)
    elif style==2:
        disk(.035,.605,.25,steel,.055)
        disk(.27,.49,.11,satin)
        lathe("Twisted flutes",[(.43,.357),(.62,.36),(.69,.52),(.68,1.87),
              (.59,2.012),(.54,2.01),(.562,1.93),(.55,.49),(.43,.49),(.43,.357)],
              mat,44,.023,7.)
        disk(.368,.477,1.692,satin)
        disk(1.997,.547,.074,steel)
        oval(2.35,.776,.58,opal)
        disk(2.895,.26,.032,satin)
    elif style==3:
        disk(.03,.51,.11,metal)
        oval(.67,.637,.653,satin)
        disk(1.25,.24,.27,metal)
        oval(1.51,.744,.22,opal)
        lathe("Pleated cone",[(.324,2.715),(.332,2.672),(1.086,1.481),(1.138,1.457),
                            (1.157,1.511),(.48,2.711),(.431,2.73),(.324,2.715)],satin,61,.019)
        disk(2.715,.416,.024,metal)
        oval(2.735,.272,.114,opal)
    elif style==4:
        disk(.035,.65,.138,satin,.05)
        disk(.154,.343,.102,brass)
        # A broad ceramic arch on a ring foot suspends the glass sphere.
        # The stock tube discards the last ring. Weld both rotations here
        # instead, otherwise a black one-degree gap cuts through the glaze.
        u,v = np.meshgrid(np.arange(384)*2*pi/384,np.arange(72)*2*pi/72)
        r=1.21+.145*np.cos(v)
        x=np.stack([r*np.cos(u),.145*np.sin(v),1.484+r*np.sin(u)],axis=-1)
        i=np.arange(u.size).reshape(u.shape)
        k=np.roll(i,-1,axis=0)
        f=np.stack([i,k,np.roll(k,-1,axis=1),np.roll(i,-1,axis=1)],axis=-1)
        kit.add("Porcelain hoop",kit.mesh("Hoop",x.reshape(-1,3),f.reshape(-1,4)),mat=satin)
        disk(2.136,.134,.515,metal)
        oval(1.551,.64,.661,opal)
    elif style==5:
        disk(.04,.63,.085,metal)
        lathe("Stoneware",[(0,.108),(.625,.108),(.651,.15),(.60,.725),
            (.258,1.375),(.19,1.925),(.19,2.03),(0,2.03)],satin,32,.037)
        disk(1.94,.205,.115,steel)
        oval(2.096,1.287,.225,opal)
        oval(2.267,1.312,.268,satin)
        disk(2.488,.17,.17,metal)
    elif style==6:
        disk(.036,.597,.094,metal)
        disk(.117,.402,.923,satin,.09)
        disk(1.,.333,.155,brass)
        for j in range(3):
            oval(1.321+j*.541,[.86,.94,.74][j],.377,[opal,satin,opal][j])
        disk(2.747,.28,.055,metal)
    elif style==7:
        disk(.036,.562,.084,satin)
        disk(.115,.288,.12,metal)
        bent([(0,0,.15),(0,0,.745),(-.79,0,1.544),(-.79,0,2.72),
              (-.14,0,2.827),(.436,0,2.621),(.436,0,2.137)],.087,steel)
        bent([(0,0,.27),(0,0,.74),(-.45,0,1.21)],.173,satin)
        oval(1.862,.674,.682,opal,.436)
        cap=lathe("Reading hood",[(0,1.77),(.711,1.77),(.72,1.822),
                  (.62,2.275),(.36,2.544),(0,2.571)],satin)
        cap.location.x=.436
    elif style==8:
        for z in [.037,.371,.705]:
            disk(z,.652,.305,satin,.104)
            disk(z+.305,.553,.039,brass)
        disk(1.039,.105,.99,brass)
        oval(2.,.933,.223,opal)
        lathe("Ribbon",[(0,1.99),(1.051,1.99),(1.112,2.005),
              (.926,2.717),(.861,2.736),(.092,2.736),(0,2.698)],satin,84,.012)
        disk(2.731,.147,.071,brass)
    elif style==9:
        disk(.037,.603,.167,satin)
        disk(.195,.136,.515,steel)
        for j in [-1,1]:
            bent([(0,0,.45),(0,0,.871),(j*.665,0,1.039),(j*.69,0,1.58+j*.432)],.063,metal)
            z=1.54+j*.427
            oval(z+.302,.568,.56,opal,j*.69)
            foot=oval(z+.205,.578,.50,satin,j*.69)
            foot.scale.z=.373
    elif style==10:
        disk(.036,.539,.098,steel)
        disk(.134,.477,1.057,satin,.09)
        oval(1.355,.59,.495,mat)
        disk(1.127,.106,.908,metal)
        oval(2.028,.879,.277,opal)
        lathe("Bonnet",[(0,1.986),(.956,1.986),(.997,2.01),
                        (.992,2.615),(.61,2.93),(0,2.98)],satin)
    else:
        disk(.032,.522,.21,satin)
        disk(.231,.124,.928,brass)
        oval(1.86,.77,.875,opal)
        # The shell needs a second surface at the inner glass/air boundary.
        lathe("Lantern",[(.10,.872),(.782,.893),(1.047,1.386),(1.004,2.304),
                  (.65,2.81),(.092,2.836),(.092,2.792),(.61,2.771),(.96,2.274),
                  (1.,1.405),(.75,.935),(.10,.916),(.10,.872)],mat,70,.015)
        disk(2.811,.275,.064,satin)
        disk(2.871,.095,.052,brass)
    # A seam and touch switch add a small, sharp scale cue.
    if style not in [3,4,7]:
        oval(.068,.021,.014,metal,.096,-floor-.006)
    kit.area("Underglow",.6,4.9,(0,-.28,1.38),(0,-.76,.1),(1.,.74,.46))


def shoot(code,width,samples,path):
    scene = optics.studio(width,samples)
    scene.render.resolution_y = width
    scene.render.image_settings.color_depth = "8"
    scene.cycles.max_bounces = 13
    scene.cycles.transmission_bounces = 10
    scene.cycles.adaptive_threshold = .009
    scene.view_settings.exposure = -.83
    model(code)
    # The paper is shared with the website's photography. A warm key and
    # cool strip cut distinctive catchlights in the lacquer and polished lip.
    mat=kit.paint("Cyclorama",kit.srgb("e6e5e0"),.54,.28)
    kit.add("Sweep",kit.mesh("Paper",[(-90,-90,0),(90,-90,0),(90,90,0),(-90,90,0)],
                             [(0,1,2,3)]),mat=mat)
    kit.area("Silk",(4.8,5.2),340,(-4,-4.5,6.42),(0,0,1.37),(1.,.954,.893))
    kit.area("Door",(.65,4.7),116,(4,1.5,4.35),(0,0,1.4),(.81,.92,1.))
    kit.area("Window",(3.45,1.42),190,(-1.9,3.32,5.61),(0,0,.27),(.9,.94,1.))
    target=Vector((0.,0.,1.42))
    optics.camera(scene,13,target,3.96)
    off=Vector((3.65,-10.14,2.585))
    scene.camera.location=target+off
    scene.camera.rotation_quaternion=(-off).to_track_quat("-Z","Y")
    scene.camera.data.lens=101
    temp=path.with_suffix(".pending.png")
    scene.render.filepath=str(temp)
    bpy.ops.render.render(write_still=True)
    temp.replace(path)


def run():
    p=argparse.ArgumentParser()
    p.add_argument("shot",choices=["catalog"])
    p.add_argument("--models",type=str)
    p.add_argument("--width",type=int,default=1440)
    p.add_argument("--samples",type=int,default=96)
    p.add_argument("--tag",default="print")
    q=p.parse_args(sys.argv[sys.argv.index("--")+1:])
    items=list(map(int,q.models.split(","))) if q.models else list(range(96))
    out=STORE/q.tag
    out.mkdir(parents=True,exist_ok=True)
    for i in items:
        file=out/f"{i:02}.png"
        if not file.exists():
            print("EXPOSE",i,flush=True)
            shoot(i,q.width,q.samples,file)


if __name__=="__main__":
    run()
