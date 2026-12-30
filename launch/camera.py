"""Production camera for the desktop, editorial graphics and working wall.

All layers live in one continuous space. A tray can be picked up and handed
to another cursor while its text, press point and reflection remain attached.
The paper, glass and shutter passes operate in linear light. UI extraction
is separate so the native editor cannot acquire a fictional edge or button.
"""
from collections import OrderedDict
from contextlib import contextmanager
from functools import lru_cache
from math import cos, sin, hypot, exp, atan2
from pathlib import Path
import sys

import cv2
import moderngl as gl
import numpy as np
from PIL import Image

from continuity import (CACHE, ROOT, OPTICS, FPS, NATIVE, EDITOR, REEL, FRAMES,
                        read, choose, clamp, ease, ramp, ROLES)
from paint import BLACK, BLUE, HAIR, Page, word, glyph, rgb

GL = ROOT/"launch"/"gl"
QUAD = (ROOT/"film"/"gl"/"full.vert").read_text(encoding="utf-8")
cv2.setNumThreads(3)


def shader(name):
    return (GL/name).read_text(encoding="utf-8")


@lru_cache(1024)
def linear(color):
    return tuple((c/255.)**2.18 for c in rgb(color)[:3])


def picture(file):
    data=cv2.imread(str(file),cv2.IMREAD_COLOR)
    if data is None:
        raise OSError(file)
    return cv2.cvtColor(data,cv2.COLOR_BGR2RGB)


class Library:
    """Upload only what's in view. Constant-size moving plates are streamed
    one frame at a time. The cache also has a hard size cap so an entire
    bilingual shoot does not retain several gigabytes of past negatives.
    """
    def __init__(self,ctx,limit):
        self.ctx=ctx
        self.assets=OrderedDict()
        self.resident=0
        self.capacity=limit*1024**2
        self.movies={}
        self.loaders={}

    def register(self,key,gen):
        self.loaders[key]=gen

    def send(self,im,premul=False):
        if isinstance(im,Page):
            im=im.im
        if isinstance(im,(Path,str)):
            im=picture(im)
        if isinstance(im,Image.Image):
            # PIL performs the rounded channel multiplication in C. Actual
            # product layers already arrive in premultiplied form.
            if im.mode=="RGBA" and not premul:
                im=im.convert("RGBa")
            raw=im.tobytes()
            w,h=im.size
            n=len(im.getbands())
        else:
            im=np.ascontiguousarray(im,dtype=np.uint8)
            h,w,n=im.shape
            raw=im
        tex=self.ctx.texture((w,h),n,raw,alignment=1)
        tex.repeat_x=tex.repeat_y=False
        tex.build_mipmaps()
        tex.filter=(gl.LINEAR_MIPMAP_LINEAR,gl.LINEAR)
        tex.anisotropy=8
        return tex

    def get(self,key,gen=None):
        if isinstance(key,gl.Texture):
            return key
        if key in self.assets:
            self.assets.move_to_end(key)
            return self.assets[key][0]
        if gen is None and key in self.loaders:
            gen=self.loaders[key]
        if gen is None:
            if not isinstance(key,Path):
                raise KeyError(key)
            im=key
        else:
            im=gen()
        tex=self.send(im)
        size=tex.width*tex.height*tex.components*4//3
        while self.assets and self.resident+size>self.capacity:
            _,(old,cost)=self.assets.popitem(last=False)
            self.resident-=cost
            old.release()
        self.assets[key]=(tex,size)
        self.resident+=size
        return tex

    def play(self,name,seq,reader):
        prev=self.movies.get(name)
        if prev and prev[0]==seq:
            return prev[1]
        data=reader()
        if prev and prev[1].size==data.shape[1::-1]:
            tex=prev[1]
            tex.write(np.ascontiguousarray(data))
            tex.build_mipmaps()
        else:
            if prev:
                prev[1].release()
            tex=self.send(data,True)
        self.movies[name]=(seq,tex)
        return tex

    def empty(self):
        for tex,_ in self.assets.values():
            tex.release()
        for _,tex in self.movies.values():
            tex.release()
        self.assets.clear()
        self.movies.clear()
        self.resident=0


class Camera:
    def __init__(self,lang="zh",width=1280,*,proof=True,capacity=1450):
        self.lang,self.w,self.h,self.proof=lang,width,width*9//16,proof
        self.size=(self.w,self.h)
        self.zh=(lang=="zh")
        self.ctx=c=gl.create_standalone_context(require=430)
        self.lib=Library(c,capacity)
        self.raw=c.texture(self.size,4,dtype="f2")
        self.raw.repeat_x=self.raw.repeat_y=False
        self.target=c.framebuffer(self.raw,c.depth_renderbuffer(self.size))
        self.ground=c.texture(self.size,4,dtype="f2")
        self.ground.repeat_x=self.ground.repeat_y=False
        self.copy=c.framebuffer(self.ground)
        self.ground.build_mipmaps(0,7)
        self.ground.filter=(gl.LINEAR_MIPMAP_LINEAR,gl.LINEAR)
        self.exposed=c.texture(self.size,4,dtype="f2")
        self.exposed.repeat_x=self.exposed.repeat_y=False
        self.accum=c.framebuffer(self.exposed)
        self.final=c.framebuffer(c.texture(self.size,3))
        self.p=c.program(vertex_shader=shader("plane.vert"),fragment_shader=shader("print.frag"))
        self.p["ink"]=0
        self.p["background"]=1
        self.plane=c.vertex_array(self.p,[])
        self.env,self.bg=self.full(shader("paper.frag"))
        self.env["desk"]=0
        self.iris,self.finish=self.full(shader("output.frag"))
        self.iris["negative"]=0
        self.white=self.lib.send(np.full((4,4,3),255,np.uint8))
        self.desk=self.lib.send(ROOT/".cache"/"optics"/"desk-print.png")
        self.labels=read(NATIVE/"labels.json")
        self.uncut=set()
        self.instructions={}
        self.negative={}
        self.wall=None
        self.camera()
        self.zero(0)
        print("GPU",c.info["GL_RENDERER"],self.size,lang,"proof" if proof else "master",flush=True)

    def full(self,frag):
        pg=self.ctx.program(vertex_shader=QUAD,fragment_shader=frag)
        return pg,self.ctx.vertex_array(pg,[])

    def L(self,zh,en):
        return zh if self.zh else en

    def zero(self,f):
        self.n=f
        self.t=f/FPS
        self.pose=(0.,0.,1.,0.,0.,1.)
        self.gain=1.
        self.sat=1.
        self.grain=.72
        self.memo=None
        self.snapped=False
        self.p["paper"]=self.t,float(self.w),1.,0.

    def camera(self,x=960,y=540,z=1,yaw=0,pitch=0,roll=0,dof=0,focus=0,lens=3180):
        self.p["camera"]=x,y,z,lens
        self.p["tilt"]=yaw,pitch,roll,dof
        self.p["focal"]=focus
        self.zoom=z

    def again(self):
        self.target.use()
        self.ctx.enable_only(gl.BLEND)
        self.ctx.blend_func=gl.ONE,gl.ONE_MINUS_SRC_ALPHA
        self.ground.use(1)

    def start(self,base="#c9dcf7",shine=.5,still=0,scale=1.,soft=0):
        self.target.use()
        self.ctx.enable_only(gl.NOTHING)
        self.env["rig"]=self.t,still,scale,soft
        self.env["light"]=*linear(base),shine
        self.desk.use(0)
        self.bg.render(gl.TRIANGLES,vertices=3)
        self.again()
        self.camera()

    def take_background(self):
        # Read the already lit image exactly once per group of refractors.
        # Scenes keep foreground tasks on a separate focal plane.
        self.ctx.copy_framebuffer(self.copy,self.target)
        self.ground.build_mipmaps(0,7)
        self.again()
        self.snapped=True

    @contextmanager
    def place(self,x,y,scale=1.,angle=0.,lift=0.,alpha=1.,origin=(0.,0.)):
        """Parent a complete artwork, including its cursor and shadows.
        Scale precedes the local rotation. Positive height is toward the eye.
        """
        old=self.pose
        ox,oy,s,a,z,m=old
        k=s*scale
        b=a+angle
        px,py=origin
        dx=ox+s*(cos(a)*x-sin(a)*y)-k*(cos(b)*px-sin(b)*py)
        dy=oy+s*(sin(a)*x+cos(a)*y)-k*(sin(b)*px+cos(b)*py)
        self.pose=(dx,dy,k,b,z+lift*s,m*alpha)
        try:
            yield
        finally:
            self.pose=old

    def layer(self,src,x,y,w,h=None,*,mode=1,col="#ffffff",a=1.,z=0.,rot=0.,r=0.,
              shadow=0.,gloss=0.,defocus=0.,wipe=1.,uv=(0.,0.,1.,1.),stroke=0.,
              thickness=0.,dye=0.,frost=0.):
        ox,oy,k,b,h0,alpha=self.pose
        a*=alpha
        if a<.00015 or wipe<=0 or k*w<.045:
            return
        tex=self.lib.get(src) if mode==1 or mode>=3 else self.white
        if h is None:
            h=w*tex.height/tex.width*uv[3]/uv[2]
        if k*h<.045:
            return
        x,y=ox+k*(cos(b)*x-sin(b)*y),oy+k*(sin(b)*x+cos(b)*y)
        p=self.p
        tex.use(0)
        p["mode"]=mode
        p["box"]=x,y,w*k,h*k
        p["move"]=h0+z*k,b+rot,max(shadow*k*2.67+2.,defocus*2.),defocus
        p["finish"]=min(r,h*.5,w*.5)*k,shadow*k,gloss,wipe
        p["tint"]=*linear(col),clamp(a)
        p["crop"]=uv
        p["optical"]=thickness*k,dye,frost*k,stroke*k
        self.plane.render(gl.TRIANGLE_STRIP,vertices=4)

    def box(self,x,y,w,h,col=BLACK,**opts):
        self.layer(None,x,y,w,h,mode=0,col=col,**opts)

    def dot(self,x,y,r,col=BLACK,**opts):
        self.box(x,y,r*2,r*2,col,r=r,**opts)

    def line(self,x,y,u,v,color=HAIR,weight=1,**opts):
        length=hypot(u-x,v-y)
        if length>.03:
            self.box((x+u)*.5,(y+v)*.5,length+weight,weight,color,
                     r=weight*.5,rot=atan2(v-y,u-x),**opts)

    def glass(self,x,y,w,h,r=32,thickness=14,dye=.33,frost=12,shadow=43,
              col="#fafdff",**opts):
        if not self.snapped:
            self.take_background()
        self.layer(None,x,y,w,h,mode=2,col=col,r=r,shadow=shadow,thickness=thickness,
                   dye=dye,frost=frost,**opts)

    def text(self,x,y,s,pt,col=BLACK,weight=570,align="c",face=None,track=None,
             scale=1.,maxw=None,d=4,stops=None,**opts):
        if not s or not str(s).strip():
            return 0
        key=("title",str(s),pt,weight,face,track,d,tuple(stops or []))
        tex=self.lib.get(key,lambda:word(str(s),pt,weight,face,track,d,stops=stops))
        w=tex.width*scale/d
        if maxw:
            w=min(w,maxw)
        x+=w*{"c":0.,"l":.5,"r":-.5}[align]
        self.layer(tex,x,y,w,col=col if not stops else "#ffffff",**opts)
        return w

    def icon(self,name,x,y,size,col=BLACK,**opts):
        tex=self.lib.get(("symbol",name),lambda:glyph(name))
        self.layer(tex,x,y,size*32/27,col=col,**opts)

    def pointer(self,x,y,k=2.2,role=None,hit=-1.,badge=True,a=1.,phase=None,**opts):
        if a<.001 or k<.015:
            return
        if role:
            pulse=int(0<=hit<.168)
            locale=self.lang if badge else "bare"
            key=f"{locale}-{role}-{pulse}"
            label=self.labels[key]
            w,h=label["size"]
            dx,dy=label["at"]
            scale=label["scale"]
            def pixels():
                return np.fromfile(NATIVE/(key+".rgba"),np.uint8).reshape(h,w,4)
            tex=self.lib.get(("badge",key),pixels)
        else:
            # The measured sequence has a separate 550 ms press with a fixed
            # contact. Do not make a moving press ring follow a departing hand.
            moment=self.t if phase is None else phase
            i=270+int(hit*60) if 0.<=hit<.55 else round(269*(1-abs((moment/4.5)%2-1)))
            def pixels():
                return np.fromfile(NATIVE/f"tip-{i:03}.rgba",np.uint8).reshape(512,512,4)
            tex=self.lib.play("pointer",i,pixels)
            scale,w,h,dx,dy=8,512,512,256,256
        self.layer(tex,x+(w*.5-dx)*k/scale,y+(h*.5-dy)*k/scale,w*k/scale,h*k/scale,a=a,**opts)

    def native(self,name,*,alpha=1.,frame=None):
        idx,count=EDITOR[name]
        index=min(count-1,max(0,round(self.index-idx if frame is None else frame)))
        seq=(self.lang,name,index)
        def pixels():
            path=NATIVE/(self.lang+"-"+name)/f"{index:04}.rgba"
            return np.fromfile(path,np.uint8).reshape(640,3120,4)
        tex=self.lib.play("editor",seq,pixels)
        # Use the same desktop, premultiplied *display* blend and 8-bit
        # rounding as the product preview. During the hold, the texture
        # is addressed directly: one UI pixel for one UHD output sample.
        # Only the rack in/out (or a small proof camera) needs a filter.
        if frame is None:
            self.desk.use(1)
            direct=self.w==3840 and self.zoom==1. and alpha==1.
            mode=4 if direct else 3
        else:
            # The reduced side-by-side shot lives over a different
            # background. Preserve its linear-light plate outside the
            # window, including the transparent margins of the shadow.
            self.take_background()
            mode=5
        self.layer(tex,960,561,1560,320,mode=mode,a=alpha)
        self.ground.use(1)

    def negative_frame(self,shot,index):
        n=int(round(index))
        def read_frame():
            path=OPTICS/shot/f"{n:04}.png"
            if path.is_file():
                return picture(path)
            if not self.proof:
                raise FileNotFoundError(path)
            self.uncut.add(shot)
            if shot=="duet":
                j=min([0,57,144,228,310,389,449],key=lambda i:abs(n-i))
                return picture(OPTICS.parent/"color"/shot/f"{j:04}.png")
            if shot=="closing":
                j=min([0,72,123,163,197,220,247,285,324,404],key=lambda i:abs(n-i))
                return picture(OPTICS.parent/"bright"/shot/f"{j:04}.png")
            if shot=="eight":
                j=min([0,33,62,96,111,143,165,192,220,261,285,313,337],key=lambda i:abs(n-i))
                return picture(OPTICS/shot/f"{j:04}.png")
            return picture(ROOT/".cache"/"optics"/(shot+"-print.png"))
        return self.lib.play("optical-"+shot,n,read_frame)

    def frame(self,n,exposure=0.,steps=1,*,draw=None):
        """Shutter integration never straddles a hard edit. The independent
        Cycles negatives already have a real shutter and are held for the
        duration of a single film frame while the outer camera moves.
        """
        if draw is None:
            from cut import shot
            draw=shot
        c=self.ctx
        if steps>1:
            self.accum.use()
            self.accum.clear(0,0,0,0)
        self.index=int(n)
        for i in range(steps):
            self.zero(n+exposure*((i+.5)/steps-.5))
            draw(self)
            if steps>1:
                self.accum.use()
                c.enable_only(gl.BLEND)
                c.blend_func=gl.ONE,gl.ONE
                self.iris["mode"]=0
                self.iris["grade"]=1.,1.,0.,1./steps
                self.raw.use(0)
                self.finish.render(gl.TRIANGLES,vertices=3)
        c.enable_only(gl.NOTHING)
        self.final.use()
        self.iris["mode"]=1
        self.iris["grade"]=self.gain,self.sat,self.grain,1.
        (self.raw if steps==1 else self.exposed).use(0)
        self.finish.render(gl.TRIANGLES,vertices=3)
        return np.frombuffer(self.final.read(components=3,alignment=1),np.uint8).reshape(self.h,self.w,3)
