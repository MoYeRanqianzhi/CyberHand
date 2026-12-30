"""Deterministic ink pass. A seek to any frame reconstructs the sheet
from the same stroke list. The program never samples an artist's final
image. Only one uncorrelated physical grain map is shared across strokes.
"""
import moderngl as gl
import numpy as np
from PIL import Image

from timeline import HERE, ROOT, CACHE


def glsl(name):
    return (HERE/name).read_text(encoding="utf-8")


class Press:
    def __init__(self,ctx,density=4):
        from koi import work
        self.ctx=ctx
        self.sheet=work()
        vertices=self.sheet.vertices()
        self.count=len(vertices)
        self.w,self.h=1920*density,1080*density
        self.image=ctx.texture((self.w,self.h),4)
        self.image.repeat_x=self.image.repeat_y=False
        self.image.anisotropy=8
        self.fb=ctx.framebuffer(self.image)
        quad=(ROOT/"film/gl/full.vert").read_text(encoding="utf-8")
        self.base=ctx.program(vertex_shader=quad,fragment_shader=glsl("washi.frag"))
        self.ink=ctx.program(vertex_shader=glsl("pigment.vert"),fragment_shader=glsl("pigment.frag"))
        self.base["noiseMap"]=self.ink["noiseMap"]=0
        self.vbo=ctx.buffer(vertices.astype("f4"))
        self.board=ctx.vertex_array(self.base,[])
        self.brush=ctx.vertex_array(self.ink,[(self.vbo,"2f 4f 2f 4f 1f 2f",
                                  "point","shape","kind","dye","seed","speed")])
        noise=np.random.default_rng(32536).integers(0,256,(1024,1024),np.uint8)
        self.noise=ctx.texture((1024,1024),1,noise)
        self.noise.build_mipmaps()
        self.noise.filter=(gl.LINEAR_MIPMAP_LINEAR,gl.LINEAR)
        self.last=None

    def print(self,n,region=(0.,0.,1920.,1080.)):
        if self.last!=(n,region):
            self.fb.use()
            self.base["sheet"]=self.ink["sheet"]=region
            self.noise.use(0)
            self.ctx.enable_only(gl.NOTHING)
            self.board.render(gl.TRIANGLES,vertices=3)
            self.ctx.enable_only(gl.BLEND)
            self.ctx.blend_func=gl.ONE,gl.ONE_MINUS_SRC_ALPHA
            self.ink["tick"]=float(n)
            self.brush.render(gl.TRIANGLE_STRIP,vertices=self.count)
            self.image.build_mipmaps()
            self.image.filter=(gl.LINEAR_MIPMAP_LINEAR,gl.LINEAR)
            self.last=(n,region)
        return self.image

    def save(self,n,path):
        self.print(n)
        out=Image.frombytes("RGB",(self.w,self.h),self.fb.read(components=3,alignment=1))
        out.save(path,compress_level=1)


if __name__=="__main__":
    import argparse
    p=argparse.ArgumentParser()
    p.add_argument("--density",type=int,default=2)
    p.add_argument("frames",type=int,nargs="*",default=[649])
    args=p.parse_args()
    press=Press(gl.create_standalone_context(require=430),args.density)
    print(press.sheet.export(),"strokes and points",press.count,"vertices")
    for frame in args.frames:
        press.save(frame,CACHE/"drawing"/f"{frame:03}.png")
        assert press.ctx.error=="GL_NO_ERROR"
