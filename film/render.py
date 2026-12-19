"""Fixed-clock OpenGL film renderer. The first row in every texture is the top
of the photographed image, including textures read back for the video encoder.
"""
from pathlib import Path
import argparse
import functools
import subprocess
import time

import cv2
import moderngl as gl
import numpy as np
from PIL import Image,ImageDraw,ImageFont

from native import Native, ROOT

HERE = Path(__file__).resolve().parent
CACHE = ROOT / ".cache"
SHOTS = CACHE/"shots"
SHOTS.mkdir(exist_ok=True,parents=True)
FPS=60
DURATION=60
VERTEX = """#version 430
out vec2 uv;
void main(){
    uv=vec2((gl_VertexID<<1)&2,gl_VertexID&2);
    gl_Position=vec4(uv*2.-1.,0.,1.);
}
"""


def label(words, size=170, spacing=0, face="serif", weight=500):
    # Inter-glyph tracking is measured in thousandths of an em. Keep
    # transparent gutters on the atlas for the lens to defocus into.
    files={"serif":"NotoSerifSC-VF.ttf","sans":"NotoSansSC-VF.ttf",
           "mark":str(ROOT / "assets" / "Manrope.ttf"), "code":"consola.ttf"}
    font=ImageFont.truetype(files[face],size)
    if face!="code":
        font.set_variation_by_axes([weight])
    image=Image.new("L",(int(size*(len(words)*1.6+1)),size*2))
    draw=ImageDraw.Draw(image)
    x=size*.25
    for char in words:
        draw.text((x,size*1.3),char,fill=255,font=font,anchor="ls")
        x+=font.getlength(char)+size*spacing/1000
    box=image.getbbox()
    return np.asarray(image.crop((box[0]-12,box[1]-12,box[2]+12,box[3]+12)))


class Set:
    def __init__(self,w,h):
        self.w,self.h=w,h
        self.ctx=gl.create_standalone_context(require=430)
        print("OpenGL", self.ctx.info["GL_RENDERER"],w,h,flush=True)
        self.targets={}
        self.programs={}
        self.textures={}
        self.native={}
        self.base=(HERE/"gl/common.glsl").read_text("utf-8")
        self.target("frame",dtype="f1")
        self.target("raw")
        self.target("glow",scale=2)
        self.noise=self.texture("noise",np.random.default_rng(891).integers(
            0,256,(512,512),dtype=np.uint8),repeat=True)
        self.t=0.

    def target(self,name,scale=1,dtype="f2",w=None,h=None):
        if name not in self.targets:
            tex=self.ctx.texture((w or self.w//scale,h or self.h//scale),4,dtype=dtype)
            tex.repeat_x=tex.repeat_y=False
            self.targets[name]=self.ctx.framebuffer([tex])
        return self.targets[name].color_attachments[0]

    def texture(self,name,img,repeat=False,levels=True):
        if name not in self.textures:
            if callable(img): img=img()
            h,w=img.shape[:2]
            components=1 if img.ndim==2 else img.shape[2]
            img=np.ascontiguousarray(img)
            tex=self.ctx.texture((w,h),components,img,dtype={
                np.dtype("uint8"):"f1",np.dtype("float16"):"f2",
                np.dtype("float32"):"f4"}[img.dtype])
            tex.repeat_x=tex.repeat_y=repeat
            if levels:
                tex.build_mipmaps()
                tex.anisotropy=4.
            self.textures[name]=tex
        return self.textures[name]

    def plate(self,name,index):
        if name not in self.native:
            self.native[name]=Native(name)
        item=self.native[name]
        if item.at!=index:
            img=item.read(index)
            if name in self.textures:
                self.textures[name].write(img)
                self.textures[name].build_mipmaps()
            else:
                self.texture(name,img)
        return self.textures[name]

    def title(self,words,*args):
        return self.texture((words,args),lambda:label(words,*args))

    def draw(self,dest,shader,**values):
        if shader not in self.programs:
            text=(HERE/"gl"/f"{shader}.glsl").read_text("utf-8")
            program=self.ctx.program(vertex_shader=VERTEX,
                fragment_shader="#version 430\n"+self.base+"\n#line 1\n"+text)
            self.programs[shader]=(program,self.ctx.vertex_array(program,[]))
        program,vao=self.programs[shader]
        fb=self.targets[dest]
        fb.use()
        inputs={"time":self.t,"res":fb.size,"noiseMap":self.noise,**values}
        unit=0
        for name,value in inputs.items():
            if name not in program:
                continue
            if isinstance(value,gl.Texture):
                value.use(unit)
                value=unit
                unit+=1
            if isinstance(value,np.ndarray):
                program[name].write(np.asarray(value,dtype="f4").tobytes())
            else:
                program[name].value=value
        vao.render(mode=gl.TRIANGLES,vertices=3)
        return fb.color_attachments[0]

    def scene(self,t):
        self.t=t
        if t<4.8:
            self.draw("raw","jewel",brand=self.title("CyberHand",320,-49,"mark",560))
            return .21
        if t<13.2:
            self.target("silk")
            cloth=self.draw("silk","silk")
            cloth.build_mipmaps(max_level=6)
            self.draw("raw","voice",desk=cloth,
                      glass=self.plate("voice",max(0,min(503,round((t-4.8)*60)))),
                      wake=self.title("一声唤醒",224,121,"serif",555),
                      done=self.title("说完，自动提交",224,48,"serif",555))
            return .13
        raise ValueError(t)

    def render(self,i):
        t=i/FPS
        strength=self.scene(t)
        src=self.target("raw")
        src.build_mipmaps(max_level=5)
        bloom=self.draw("glow","halo",scene=src)
        bloom.build_mipmaps()
        cut=min(1,.11+t*4.6,max(0,(DURATION-t-.1)*1.85))
        self.draw("frame","resolve",scene=src,bloom=bloom,phase=float(i%512),glow=strength,cut=cut)
        return self.targets["frame"].read(components=3,alignment=1)

    def close(self):
        for plate in self.native.values():
            plate.close()
        for program,vao in self.programs.values():
            vao.release()
            program.release()
        for f in self.targets.values():
            f.color_attachments[0].release()
            f.release()
        for tex in self.textures.values():
            tex.release()
        self.ctx.release()


def main():
    p=argparse.ArgumentParser()
    p.add_argument("-w","--width",type=int,default=1280)
    p.add_argument("--stills",nargs="+",type=float)
    args=p.parse_args()
    w=args.width
    assert w%16==0
    h=w*9//16
    render=Set(w,h)
    try:
        for t in args.stills:
            frame=round(t*FPS)
            img=render.render(frame)
            path=SHOTS/f"{frame:04d}.png"
            Image.frombytes("RGB",(w,h),img).save(path,compress_level=2)
            print(path.name,flush=True)
    finally:
        render.close()


if __name__=="__main__":
    main()
