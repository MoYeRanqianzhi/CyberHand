"""Headless 3-D shot renderer. Write the lens image directly into a
linear HDR target; the second pass handles glare, glass and typography.
"""
from pathlib import Path
import argparse
import time

import moderngl as gl
import numpy as np
from PIL import Image
import desks
import geometry as geo
from lettering import release, wordmark
from reels import CACHE, CREW, EDIT, AUDIT, DEVELOP, RELEASE, WALL, FPS

GL = Path(__file__).parent / "gl"


def source(name):
    return (GL / name).read_text(encoding="utf-8")


def texture(ctx, a, mip=True):
    a=np.ascontiguousarray(a)
    h,w,c=a.shape
    mat=ctx.texture((w,h), c, a, alignment=1)
    mat.repeat_x=mat.repeat_y=False
    if mip:
        mat.build_mipmaps()
        mat.filter=(gl.LINEAR_MIPMAP_LINEAR,gl.LINEAR)
        mat.anisotropy=4
    return mat


def shutter(t):
    """Integrate only within a shot. The high-speed camera move over
    thousands of physical black seams needs a longer exposure than a
    hovering pointer. Reduce it smoothly as the silhouette settles.
    """
    if t >= WALL:
        local = t-WALL
        amplitude = geo.ramp(local, .17, 1.3)*(1.-geo.ramp(local, 9.95, 11.48))
        fast = geo.ramp(local, 4.1, 7.53)
        fraction = (.44+.38*fast)*amplitude
        count = 19 if fast > .42 else 11
    else:
        fraction, count = 0., 5
        for start,end,exposure in ((.30,1.84,.40),(6.34,CREW,.51),(CREW,EDIT,.49),
                                  (EDIT+1.,AUDIT-.16,.47),(AUDIT+1.54,AUDIT+2.67,.31),
                                  (DEVELOP+1.64,DEVELOP+2.93,.38),(RELEASE+.41,WALL,.35)):
            if start < t < end:
                fraction=exposure*geo.ramp(t,start,start+.12)*(1.-geo.ramp(t,end-.12,end))
                break
        # At UHD a rapid desk-to-desk pan can cross 120 physical
        # pixels per frame. Five spaced copies of the typography would
        # look like a set of echoes. Raise the density only while the
        # camera or the indexed panels actually cover that distance.
        if CREW<t<EDIT:
            local=t-CREW
            count=9
            for a,b,samples in ((1.20,2.00,65),(2.51,3.42,61),
                                (3.94,5.19,51),(6.34,7.50,47)):
                if a<local<b:
                    count=samples
        elif EDIT<t<AUDIT:
            count=19 if EDIT+1.20<t<EDIT+6.3 else 7
        elif 6.39<t<CREW:
            count=23
        elif 1.60<t-AUDIT<2.64 or .80<t<1.72:
            count=25
    if fraction < .008:
        return (t,)
    return tuple(t+fraction*((j+.5)/count-.5)/FPS for j in range(count))


class Stage:
    def __init__(self,width, crowd=True):
        self.w, self.h=width, width*9//16
        self.size=(self.w,self.h)
        ctx=self.ctx=gl.create_standalone_context(require=430)
        print(ctx.info["GL_RENDERER"], self.size, flush=True)
        self.raw=ctx.texture(self.size,4,dtype="f2")
        self.raw.repeat_x=self.raw.repeat_y=False
        self.raw_frame=ctx.framebuffer(self.raw,ctx.depth_renderbuffer(self.size))
        self.shutter=ctx.program(vertex_shader=source("full.vert"),fragment_shader=source("shutter.frag"))
        self.contact=ctx.vertex_array(self.shutter,[])
        self.shutter["instant"]=0
        self.exposure=ctx.texture(self.size,4,dtype="f2")
        self.exposure.repeat_x=self.exposure.repeat_y=False
        self.accum=ctx.framebuffer(self.exposure)
        self.rgb=ctx.texture(self.size,3)
        self.final=ctx.framebuffer(self.rgb)
        self.finish=ctx.program(vertex_shader=source("full.vert"),fragment_shader=source("finish.frag"))
        self.quad=ctx.vertex_array(self.finish, [])
        self.finish["plates"]=0
        self.finish["name"]=1
        self.finish["width"]=float(width)
        self.name=texture(ctx,wordmark())
        self.github=texture(ctx,release())
        if crowd:
            self.init_crowd()

    def init_crowd(self):
        ctx=self.ctx
        p=self.lamps=ctx.program(vertex_shader=source("wall.vert"),fragment_shader=source("wall.frag"))
        grid=geo.screens()
        q=np.array([[-.5,-.5],[.5,-.5],[-.5,.5],[.5,.5]],"f4")
        self.count=len(grid)
        self.wall=ctx.vertex_array(p,[(ctx.buffer(q),"2f","quad"),
                                     (ctx.buffer(grid),"4f 4f /i","place","cue")])
        self.banks=[]
        # The two banks are immutable between frames. Playback is local
        # to a screen, with its own phase, direction and fractional frame.
        data=desks.book()
        for b in range(2):
            a=ctx.texture_array((desks.W,desks.H,32*desks.STEPS),3)
            for i in range(32):
                a.write(data[b*32+i], viewport=(0,0,i*desks.STEPS,desks.W,desks.H,desks.STEPS))
            a.repeat_x=a.repeat_y=False
            a.build_mipmaps()
            a.filter=(gl.LINEAR_MIPMAP_LINEAR,gl.LINEAR)
            self.banks.append(a)
        p["bankA"]=0
        p["bankB"]=1
        p["github"]=2
        p["scale"]=float(geo.SCALE)
        p["width"]=float(self.w)
        print(self.count, "projected screens",flush=True)

    def project(self,t):
        ctx=self.ctx
        self.raw_frame.use()
        self.raw_frame.clear(0.,0.,0.,1.,depth=1.)
        ctx.enable_only(gl.DEPTH_TEST)
        span,rot,aim,_=geo.optics(t)
        self.lamps["span"]=span
        self.lamps["angles"]=rot
        self.lamps["aim"]=aim
        self.lamps["t"]=t
        self.github.use(2)
        for i,a in enumerate(self.banks):
            a.use(i)
        self.wall.render(gl.TRIANGLE_STRIP,instances=self.count)
        ctx.disable(gl.DEPTH_TEST)

    def draw(self,t):
        if t>=WALL:
            self.project(t-WALL)
        else:
            if not hasattr(self,"front"):
                # The closer is a self-contained lens test. Foreground
                # assets aren't needed for an isolated review of the wall.
                from front import Front
                self.front=Front(self)
            self.front.draw(t)

    def image(self, t, integrate=False):
        ctx=self.ctx
        instants=shutter(t) if integrate else (t,)
        if len(instants)==1:
            self.draw(t)
            image=self.raw
        else:
            self.accum.use()
            self.accum.clear(0.,0.,0.,0.)
            self.shutter["weight"]=1./len(instants)
            for moment in instants:
                self.draw(moment)
                self.accum.use()
                ctx.enable_only(gl.BLEND)
                ctx.blend_func=gl.ONE,gl.ONE
                self.raw.use(0)
                self.contact.render(gl.TRIANGLES,vertices=3)
            image=self.exposure
        ctx.enable_only(gl.NOTHING)
        if t>=WALL:
            image.build_mipmaps(0,min(9,self.w.bit_length()-1))
            image.filter=(gl.LINEAR_MIPMAP_LINEAR,gl.LINEAR)
        else:
            image.filter=(gl.LINEAR,gl.LINEAR)
        self.final.use()
        image.use(0)
        self.name.use(1)
        self.finish["mode"]=int(t>=WALL)
        self.finish["unit"]=geo.optics(t-WALL)[3] if t>=WALL else .01
        self.finish["t"]=t-WALL if t>=WALL else t
        self.quad.render(gl.TRIANGLES,vertices=3)
        return np.frombuffer(self.final.read(components=3,alignment=1),np.uint8).reshape(self.h,self.w,3)


def samples(width, seconds, group=3, stem="sample"):
    t0=time.perf_counter()
    stage=Stage(width,max(seconds)>=WALL)
    rows=(len(seconds)+group-1)//group
    sheet=Image.new("RGB",(group*544,rows*306),"#06080c")
    for idx,t in enumerate(seconds):
        pic=Image.fromarray(stage.image(t))
        pic.save(CACHE/f"{stem}-{t:06.2f}.jpg",quality=96,subsampling=0)
        sheet.paste(pic.resize((540,304),Image.Resampling.LANCZOS),(idx%group*544,idx//group*306))
    sheet.save(CACHE/f"{stem}.jpg",quality=94)
    print("Review",len(seconds),"stills",round(time.perf_counter()-t0,2),"s",stage.ctx.error)


if __name__=="__main__":
    parser=argparse.ArgumentParser()
    parser.add_argument("--width",type=int,default=1280)
    parser.add_argument("--at",default="0,.8,1.5,2,3,4,5.5,7,8,9,9.75,10.5,11.4,12.4,13.2,14.35,15.4,16.9")
    parser.add_argument("--absolute",action="store_true")
    parser.add_argument("--name",default="sample")
    a=parser.parse_args()
    samples(a.width,[float(t)+(0 if a.absolute else WALL) for t in a.at.split(",")],stem=a.name)
