"""From the last GitHub draft to a glass pointer in 1,000 frames.

The digital dolly runs slightly faster up to the moment the thousands of
small displays resolve at the start of bar 73. The glass negative then
runs at exactly one source frame per picture, avoiding either frame skips
or a double image on the thin travelling edges. The product title catches
the glass as it settles. The source and the moving camera agree on scale.
"""
import moderngl as gl
import numpy as np

from timeline import ROOT,HERE,REEL,FPS,ease
from camera import shader
from finale import bank,lockup,geo
import bank as clips

START=REEL["wall"]
FUSION=START+640
SOLO=FUSION+round((14.22-lockup.START)*FPS)
assert lockup.START==12. and REEL["end"]-FUSION<=lockup.LENGTH


def clock(frame):
    # Piecewise linear before the physical camera handoff, with a short
    # cubic shoulder for velocity continuity. The movement travels
    # 675 virtual frames in 600 exposures, then 45 in 40. Borrow a little
    # speed early in the last 40 and meet the glass at exactly 1:1.
    delta=max(0.,frame-START)
    if delta<=600:return delta*1.125/FPS
    if delta>=640:return lockup.START+(delta-640)/FPS
    x=(delta-600)/40
    return (675+45*x+5*x*x*(1.-x))/FPS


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
    families=clips.FAMILIES
    family={v:g for g,group in enumerate(families) for v in group}
    assert set(family)==set(range(64))
    seen={(ix[i],iy[i]):v for i,v in zip(np.flatnonzero(close),clips.NEIGHBOURS,strict=True)}
    rng=np.random.default_rng(884)
    for i in np.argsort(grid[:,6],kind="stable"):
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
    assert len(grid)==13411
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
        self.fuse,self.lens=c.full((HERE/"spectrum.frag").read_text(encoding="utf-8"))
        works,neighbours,hero=clips.load(c.lang,c.proof)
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


def finale(c):
    t=clock(c.n)
    if c.index<SOLO:
        if c.wall is None:
            c.lib.empty()
            c.wall=Screens(c)
        c.wall.frame(c,t)
        return
    c.start()
    c.layer(c.negative_frame("closing",c.index-FUSION),960,540,1920,1080)
    # The last 86 exposures are reserved for an entirely steady wordmark.
    a=ease(t,15.47,16.32)
    b=ease(t,15.86,16.54)
    c.text(960,683+48*(1-a),"CyberHand",144,"#111e3a",703,face="brand",track=-7.2,a=a)
    c.text(960,829+22*(1-b),c.L("给 AI 一双手","Give AI a pair of hands"),
           c.L(49,50),"#34517d",c.L(568,542),track=c.L(1.2,-1.58),a=b)
