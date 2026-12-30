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
from reels import CACHE, WALL, FPS, END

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


class Stage:
    def __init__(self,width, crowd=True):
        self.w, self.h=width, width*9//16
        self.size=(self.w,self.h)
        ctx=self.ctx=gl.create_standalone_context(require=430)
        print(ctx.info["GL_RENDERER"], self.size, flush=True)
        self.raw=ctx.texture(self.size,4,dtype="f2")
        self.raw.repeat_x=self.raw.repeat_y=False
        self.raw_frame=ctx.framebuffer(self.raw,ctx.depth_renderbuffer(self.size))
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
        span,rot,aim,unit=geo.optics(t)
        self.lamps["span"]=span
        self.lamps["angles"]=rot
        self.lamps["aim"]=aim
        self.lamps["t"]=t
        self.github.use(2)
        for i,a in enumerate(self.banks):
            a.use(i)
        self.wall.render(gl.TRIANGLE_STRIP,instances=self.count)
        ctx.disable(gl.DEPTH_TEST)
        self.raw.build_mipmaps(0,min(9, self.w.bit_length()-1))
        self.raw.filter=(gl.LINEAR_MIPMAP_LINEAR,gl.LINEAR)
        self.final.use()
        self.raw.use(0)
        self.name.use(1)
        self.finish["mode"]=1
        self.finish["unit"]=unit
        self.finish["t"]=t
        self.quad.render(gl.TRIANGLES,vertices=3)

    def image(self, t):
        if t>=WALL:
            self.project(t-WALL)
        else:
            if not hasattr(self,"front"):
                # The closer is a self-contained lens test. Foreground
                # assets aren't needed for an isolated review of the wall.
                from front import Front
                self.front=Front(self)
            self.front.draw(t)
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
