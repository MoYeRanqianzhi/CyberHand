"""The last pullback, from a single draft to the glass cursor.

The depth-tested wall has one projector per panel. A second camera passes
through its registered image at the same scale. Glass then moves freely
in three dimensions, with its own focus, shadows and animated lighting.
There is no intermediate scaled-down picture of a wall or a logo.
"""
import moderngl as gl
import numpy as np

from camera import shader
from continuity import ROOT, REEL, FPS, activate_film, ease
import lockup
import mosaic

activate_film()
import geometry as geo

START=REEL["wall"]
FUSION=START+round(lockup.START*FPS)
SOLO=START+round(14.22*FPS)
assert geo.SCALE==lockup.GRID and geo.CENTER==lockup.CENTER


def bank(c,film):
    n,d,h,w,ch=film.shape
    assert n*d<=c.ctx.info["GL_MAX_ARRAY_TEXTURE_LAYERS"]
    tex=c.ctx.texture_array((w,h,n*d),ch)
    for i,strip in enumerate(film):
        tex.write(strip,viewport=(0,0,i*d,w,h,d))
    tex.repeat_x=tex.repeat_y=False
    tex.build_mipmaps()
    tex.filter=(gl.LINEAR_MIPMAP_LINEAR,gl.LINEAR)
    return tex


def projectors():
    """Space repeated compositions apart while screens are still readable.

    A crop of the timeline is quite different from a slide, but two
    distinct samples of that timeline can look nearly identical next to
    each other. Cast by visual family around the fixed first nine panes,
    always giving preference to the least recently seen subject nearby.
    """
    grid=geo.screens()
    ix,iy=np.rint(grid[:,:2]/geo.PITCH).astype(int).T
    close=(abs(ix)<=1)&(abs(iy)<=1)&((ix!=0)|(iy!=0))
    assert np.count_nonzero(close)==8 and np.count_nonzero(grid[:,4]==64)==1
    grid[close,4]=np.arange(65,73)
    # Keep the planes immediately next to the draft just behind the
    # centre plane. Preserve depth farther out so nearer islands of
    # light can still slide over other panels.
    grid[close,2]=.076+.44*grid[close,2]
    families=((0,1,2,44,45,47,55,57),(3,4,7,24),(5,6),(8,9),(10,11),
              (12,13,14,15,16,17,18,19,52),(20,53,54),(21,22,23),
              (25,26,27,56),(28,29,30,31,32,33,34,35,36),(37,38,50),
              (39,46,59,60,61,63),(40,41,42,43),(48,49,51),(58,62))
    family={v:g for g,clips in enumerate(families) for v in clips}
    assert set(family)==set(range(64))
    seen={(ix[i],iy[i]):v for i,v in zip(np.flatnonzero(close),mosaic.NEIGHBOURS,strict=True)}
    rng=np.random.default_rng(884)
    for i in np.argsort(grid[:,6]):
        if grid[i,6]>22:break
        x,y=ix[i],iy[i]
        if (x,y) in seen or (x,y)==(0,0):continue
        scores=rng.random(len(families))*.48
        used=set()
        for a in range(-4,5):
            for b in range(-4,5):
                v=seen.get((x+a,y+b))
                if v is not None:
                    used.add(v)
                    scores[family[v]]+=7./(a*a+b*b)**1.65
        group=families[scores.argmin()]
        clip=rng.choice([v for v in group if v not in used] or group)
        grid[i,4]=seen[x,y]=clip
    return grid


class Screens:
    def __init__(self,c):
        vertex=(ROOT/"film"/"gl"/"wall.vert").read_text(encoding="utf-8")
        self.project=c.ctx.program(vertex_shader=vertex,fragment_shader=shader("tiles.frag"))
        grid=projectors()
        self.count=len(grid)
        quad=np.array([[-.5,-.5],[.5,-.5],[-.5,.5],[.5,.5]],"f4")
        self.mesh=c.ctx.vertex_array(self.project,
                            [(c.ctx.buffer(quad),"2f","quad"),
                             (c.ctx.buffer(grid),"4f 4f /i","place","cue")])
        self.fuse,self.lens=c.full(shader("fuse.frag"))
        works,neighbours,hero=mosaic.load(c.lang,c.proof)
        self.screens=[bank(c,works[:32]),bank(c,works[32:]),
                      bank(c,neighbours),c.lib.send(hero)]
        p=self.project
        p["scale"]=float(geo.SCALE)
        p["width"]=float(c.w)
        p["frames"]=works.shape[1]
        p["closeFrames"]=neighbours.shape[1]
        for i,name in enumerate(["bankA","bankB","neighbours","github"]):
            p[name]=i
        self.fuse["plates"]=0
        self.fuse["crystal"]=1
        self.fuse["width"]=float(c.w)
        print(c.lang,self.count,"panels",works.shape,neighbours.shape,flush=True)

    def frame(self,c,t):
        span,angles,aim,_=geo.optics(t)
        span+=.007*(1.-ease(t,0.,.55))
        if t>=11.25:
            span=lockup.span(t)
        p=self.project
        p["t"]=t
        p["span"]=span
        p["angles"]=angles
        p["aim"]=aim
        c.target.use()
        c.target.clear(.009,.019,.052,1.,depth=1.)
        c.ctx.enable_only(gl.DEPTH_TEST)
        for i,film in enumerate(self.screens):film.use(i)
        self.mesh.render(gl.TRIANGLE_STRIP,instances=self.count)

        c.take_background()
        self.fuse["t"]=t
        self.fuse["unit"]=float(geo.SCALE/(span*9./16.))
        plate=c.negative_frame("closing",c.index-FUSION) if c.index>=FUSION else c.white
        c.ground.use(0)
        plate.use(1)
        c.ctx.enable_only(gl.NOTHING)
        self.lens.render(gl.TRIANGLES,vertices=3)
        c.again()


def wall(c):
    t=max(0.,(c.n-START)/FPS)
    if c.index<SOLO:
        if c.wall is None:
            c.lib.empty()
            c.wall=Screens(c)
        c.wall.frame(c,t)
        return
    c.start()
    c.layer(c.negative_frame("closing",c.index-FUSION),960,540,1920,1080)
    # Wait until the edge clears the baseline. The last 1.85 seconds are
    # reserved for the name and for the light returning to the point.
    a=ease(t,15.62,16.56)
    b=ease(t,16.11,16.91)
    c.text(960,683+48*(1-a),"CyberHand",144,"#111e3a",703,face="brand",track=-7.2,a=a)
    c.text(960,829+22*(1-b),c.L("给 AI 一双手","Give AI a pair of hands"),
           c.L(49,50),"#34517d",c.L(568,542),track=c.L(1.2,-1.58),a=b)
