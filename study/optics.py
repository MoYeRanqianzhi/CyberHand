"""Static lighting and lens studies. Run with Blender in background mode.

The optical prop is allowed to leave the desktop. The real Harness, when
present, is rendered separately by CyberHand on a crop of this background.
No film frames are emitted and no desktop UI is approximated here.
"""
import argparse
import json
import math
import os
from pathlib import Path
import sys

import bpy
import numpy as np
from mathutils import Matrix, Vector

ROOT = Path(__file__).resolve().parents[1]
OTHER = Path(os.environ.get("CYBERHAND_HAND", ROOT.parent/"promo-film"))
OUT = ROOT/".cache"/"optics"
sys.path.insert(0, str(OTHER/"film"/"stage"))
import kit

CONTACT = sys.argv[sys.argv.index("--")+1]=="code"
RIG_NAME = "code" if CONTACT else "pose"
RIG = json.loads((OUT/(RIG_NAME+".json")).read_text(encoding="utf-8"))


def studio(width, samples):
    bpy.ops.wm.read_factory_settings(use_empty=True)
    prefs=bpy.context.preferences.addons["cycles"].preferences
    prefs.compute_device_type="OPTIX"
    prefs.get_devices()
    for device in prefs.devices:
        device.use = device.type=="OPTIX"
    s=bpy.context.scene
    s.render.engine="CYCLES"
    s.render.resolution_x=width
    s.render.resolution_y=width*9//16
    s.render.resolution_percentage=100
    s.render.image_settings.file_format="PNG"
    s.render.image_settings.color_depth="16"
    s.render.image_settings.color_mode="RGB"
    s.view_settings.view_transform="Khronos PBR Neutral"
    s.view_settings.exposure=-.38
    c=s.cycles
    c.device="GPU" if any(d.use for d in prefs.devices) else "CPU"
    c.samples=samples
    c.use_adaptive_sampling=True
    c.adaptive_min_samples=min(48, max(8, samples//5))
    c.adaptive_threshold=.006
    c.use_denoising=True
    c.denoiser="OPENIMAGEDENOISE"
    c.denoising_use_gpu=True
    c.denoising_input_passes="RGB_ALBEDO_NORMAL"
    c.denoising_prefilter="ACCURATE"
    c.max_bounces=24
    c.transmission_bounces=20
    c.glossy_bounces=10
    c.diffuse_bounces=3
    c.transparent_max_bounces=24
    c.caustics_reflective=False
    c.caustics_refractive=False
    c.sample_clamp_indirect=16
    s.world=bpy.data.worlds.new("Studio")
    s.world.use_nodes=True
    n=kit.Nodes(s.world.node_tree)
    env=n("TexEnvironment", {"image": kit.image(OUT/"studio.exr")})
    # The silks are visible in glossy bounces but should not bleach the
    # paper. The floor gets its illumination from its own real soft boxes.
    diff=n("LightPath").outputs["Is Diffuse Ray"]
    fill=n.blend(env,(.42,.5,.61),diff)
    n("OutputWorld", Surface=n("Background", Color=fill, Strength=.91))
    return s


def camera(s, elevation, center, span=11.4):
    eye=Vector(center)
    tilt=math.radians(90.-elevation)
    data=bpy.data.cameras.new("Macro")
    data.lens=92.
    distance=span*data.lens/36.
    offset=Vector((0.,-math.sin(tilt),math.cos(tilt)))*distance
    s.camera=kit.add("Macro",data,loc=eye+offset)
    s.camera.rotation_mode="QUATERNION"
    s.camera.rotation_quaternion=(-offset).to_track_quat("-Z","Y")


def ground(macro):
    mat,n = kit.material("Mineral paper")
    pos=n("NewGeometry").outputs["Position"]
    xy=n("SeparateXYZ", Vector=pos)
    x,y=xy.outputs[:2]
    slant=n.math("ADD",n.math("MULTIPLY",x,.51),y)
    u=n.remap(slant,-5.8,5.6)
    color=n.ramp(u, [(0,(.68,.8,.99)),(.48,(1.,.99,.985)),(1,(.83,.89,.99))])
    # The illumination is deposited on the paper, so it is visible again
    # through the heel and the rolled edges of the glass above it.
    if macro:
        p=RIG["receiver"]
        k=1/(2*RIG["receiving_half"])
        vx=n.math("ADD", n.math("MULTIPLY",x,k),.5-k*p[0])
        vy=n.math("ADD", n.math("MULTIPLY",y,k),.5-k*p[1])
        caustic=kit.picture(n,OUT/(RIG_NAME+"-focus.exr"),n("CombineXYZ",X=vx,Y=vy))
        if CONTACT:
            # The ink is on the receiving surface. A ray going through
            # the pointer therefore sees the actual letters underneath.
            tx=n.math("ADD",n.math("MULTIPLY",x,1/7.6),.5-1.96/7.6)
            ty=n.math("ADD",n.math("MULTIPLY",y,1/4.275),.5-2.365/4.275)
            glyphs=kit.picture(n,OUT/"contact.png",n("CombineXYZ",X=tx,Y=ty),extension="EXTEND")
            color=n("MixRGB",{"blend_type":"MULTIPLY"},Fac=1.,Color1=color,Color2=glyphs)
        emit=n("MixRGB",{"blend_type":"MULTIPLY"},Fac=1.,Color1=color,Color2=caustic)
    else:
        emit=color
    base=n("BsdfPrincipled",Base_Color=color,Specular_IOR_Level=.22,Roughness=.47,
           Emission_Color=emit,Emission_Strength=.62 if macro else .48)
    n.surface(base)
    plane=kit.mesh("Paper", [(-40,-40,0),(40,-40,0),(40,40,0),(-40,40,0)], [(0,1,2,3)])
    kit.add("Paper",plane,mat=mat)
    kit.area("Windows",(11,5),566,(-3,5,10),color=(.99,.97,1.))
    kit.area("Cyan return",(3,9),370,(9,-1,5),color=(.65,.86,1.))
    kit.area("Warm return",(4,9),260,(-9,-4,4),color=(1.,.89,.83))


def macro():
    # The rolled outline and its analytic undulations are authored in the
    # previous local film. Keep the mesh in the same space as the photon pass.
    obj = np.load(OTHER/".cache"/"mesh"/"pointer.npz")
    geo = kit.mesh("Contact", obj["v"],obj["f"],obj["n"])
    mat,n=kit.material("Aquamarine")
    coords=n("TexCoord").outputs["Generated"]
    xyz=n("SeparateXYZ", Vector=coords)
    x,y=xyz.outputs[:2]
    u=n.math("ADD", n.math("MULTIPLY",x,.9), n.math("MULTIPLY",y,.1))
    dye=n.ramp(u,[(0.,(.17,.65,.98)),(.31,(.38,.89,1.)),
                  (.61,(.62,.76,1.)),(.88,(.65,.5,1.)),(1.,(.96,.56,.95))])
    glass=kit.crystal(n,ior=RIG["ior"],abbe=RIG["abbe"],tint=dye,rough=.014,film=310.)
    n.surface(glass)
    arrow=kit.add("Pointer", geo, mat=mat)
    arrow.matrix_world=Matrix(RIG["matrix"])
    # The suspended spectral inlay stops short of the polished rim.
    # Rays looking out through the clear border still see the original
    # studio. The two glossy interfaces give the center optical depth.
    inner = np.load(OTHER/".cache"/"mesh"/"core.npz")
    insert = kit.mesh("Filter", inner["v"],inner["f"],inner["n"])
    mat,n=kit.material("Cyan to violet")
    co=n("TexCoord").outputs["Generated"]
    x,y,_=n("SeparateXYZ",Vector=co).outputs[:3]
    u=n.math("ADD",n.math("MULTIPLY",x,.58),n.math("MULTIPLY",y,-.58))
    u=n.math("ADD",u,.45)
    tint=n.ramp(u,[(0.,(.05,.45,.97)),(.23,(.012,.91,1.)),
                   (.47,(.046,.25,1.)),(.78,(.65,.164,.94)),(1.,(.96,.26,.7))])
    optical=n.blend(tint,(1.,1.,1.),.31)
    n.surface(n("MixShader", Fac=.1,i1=n("BsdfTransparent",Color=optical),
                i2=n("Emission", Color=tint, Strength=1.83)))
    core=kit.add("Core",insert,mat=mat)
    core.matrix_world=arrow.matrix_world.copy()
    kit.sun(RIG["sun"],RIG["energy"],RIG["aperture"],(.975,.985,1.))


def strip(index, y0, width, height, angle, basic, optical):
    """Sweep a closed rounded cross-section along a three-dimensional rail.

    A changing roll and a broad crown make the reflected highlights move
    independently of the transmitted floor, even near a tangent edge.
    """
    a=np.linspace(-12,12,620, dtype=float)[:,None]
    phase=.16*index
    theta=np.linspace(0,2*np.pi,120,endpoint=False)[None,:]
    z0=height+.26*np.cos(.69*a+phase)
    curve=.34*a-.93*np.sin(.67*a+phase)+y0
    roll=angle+.34*np.sin(.58*a-.38*index)
    power=.62
    cos=np.cos(theta)
    sin=np.sin(theta)
    broad=width*np.sign(cos)*np.abs(cos)**power
    thin=min(width*.43,.143)*np.sign(sin)*np.abs(sin)**power
    thin=thin+.098*width*(1.-cos**2)*sin
    y=curve+np.cos(roll)*broad-np.sin(roll)*thin
    z=z0+np.sin(roll)*broad+np.cos(roll)*thin
    verts=np.stack([np.broadcast_to(a,y.shape),y,z],axis=-1).reshape(-1,3)
    ncol=y.shape[1]
    pa=np.arange(y.size-ncol).reshape(-1,ncol)
    pb=np.roll(pa,-1,axis=1)
    faces=np.stack([pa,pb,pb+ncol,pa+ncol],axis=-1).reshape(-1,4)
    body=kit.mesh("Rail "+str(index), verts, faces)
    mat,n=kit.material("Silica "+str(index))
    dye=tuple(.47+.53*i for i in basic)
    glass=kit.crystal(n,tint=dye,rough=.032,abbe=24,film=optical)
    # Wrap the shine around both edges, with true refraction in between.
    n.surface(glass)
    kit.add("Rail "+str(index),body,mat=mat)


def rails():
    cold=(.07,.7,1.)
    strip(0, -3.08,1.49,1.62, .42,(.62,.58,.99),230)
    strip(1, -1.74,.21,1.34, .44,cold,330)
    strip(2, -1.32,.076,1.14,.31,(.31,.67,1.),260)
    strip(3, 1.9,1.10,1.12,-.26,(.18,.81,1.),279)
    strip(4, 2.93,.38,1.45,.24,(.24,.39,1.),265)
    strip(5, 3.81,.90,1.94,.51,(.92,.56,.99),240)
    strip(6, 4.42,.16,1.95,.50,(1.,.84,.69),265)
    kit.sun((-1.,.74,1.65),.84,5,(.9,.94,1.))


if __name__=="__main__":
    p=argparse.ArgumentParser()
    p.add_argument("frame",choices=("glass","desk","code"))
    p.add_argument("--width",type=int,default=1280)
    p.add_argument("--samples",type=int,default=32)
    p.add_argument("--tag",default="preview")
    opt=p.parse_args(sys.argv[sys.argv.index("--")+1:])
    scene=studio(opt.width,opt.samples)
    is_macro=opt.frame!="desk"
    ground(is_macro)
    if CONTACT:
        camera(scene,50,(1.44,2.125,0),4.48)
        scene.camera.rotation_quaternion.rotate(
            Matrix.Rotation(math.radians(-8),4,"Z").to_quaternion())
        settings=scene.camera.data.dof
        settings.use_dof=True
        settings.focus_distance=(scene.camera.location-Vector((1.92,2.24,.035))).length
        settings.aperture_fstop=.33
        settings.aperture_blades=9
    else:
        camera(scene,71 if is_macro else 68,(0,0,.6))
    if is_macro:
        macro()
    else:
        rails()
    scene.render.filepath=str(OUT/(opt.frame+"-"+opt.tag+".png"))
    bpy.ops.render.render(write_still=True)
