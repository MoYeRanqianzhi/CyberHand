"""Shared camera language for the tutorial. All targets use native hit data."""
from math import sin, cos, pi
import skia as sk

from art import (PAPER, INK, DIM, BLUE, TEAL, VIOLET, R, SAMPLE, SHARP, backdrop,
                 box, clamp, color, ease, grad, gloss, info, label, lerp, paint,
                 photo, plate, pointer, step, stroke_title, width)
from ink import mark, travel, click, guide


def sweep(c, sec, opacity=1., hue=0x538dec):
    """Feather a band of bounced light over the background, under the text."""
    x = (.5 + .5 * sin(.32*sec - .93)) * 2460 - 400
    c.drawPaint(paint(PAPER, opacity, shader=grad((x-420,0.),(x+275.,955.),
        [(PAPER,0.), (0xccecff,.19), (PAPER,.39), (hue,.055), (PAPER,0.)],
        [0.,.28,.49,.60,1.])))


def wall(c, scene):
    # The still and highlights move continuously under a series of edits.
    s = scene.clock
    backdrop(c, s, zoom=1.12, wash=.32)
    sweep(c, s)
    fog = grad((478.,120.),(1120.,690.),
               [(0xf4f9ff,.52),(0xf4f9ff,.36),(0xecf4ff,.03)])
    c.drawPaint(paint(PAPER, shader=fog))


def sub(c, text):
    if not text:
        return
    # A single line in a low, translucent well keeps all product pixels
    # accessible above the captions. The same timed text is exported as SRT.
    size=42 if any(ord(x)>0x3000 for x in text) else 41
    w = min(1680,width(text,size,560))
    x=960.-w*.5
    box(c,x-36,949,w+72,83,41,0x314370,.08,blur=12.)
    box(c,x-36,944,w+72,82,41,PAPER,.88)
    box(c,x-36,944,w+72,82,41,PAPER,.85,1.8)
    label(c,text,960,1000,size,560,INK,align=.5,cap=1680.)


def section(c, scene, over, title, value="", note="", x=94.):
    """Center the current action and its working value next to the lens.

    Platform names identify look-alike forms when someone jumps to a
    chapter. Let the actual field or the caption carry everything else.
    Keep the same optical center for both a short command and a two-line
    English heading, without reserving space for unused text.
    """
    lines=title.split("\n")
    notes=note.split("\n") if note else []
    blocks=[]
    if over:
        blocks.append((over,36,660,BLUE,0))
    for i,part in enumerate(lines):
        blocks.append((part,78 if scene.zh else 73,718,INK,87 if i else 114))
    if value:
        blocks.append((value,47,610,0x133983,105))
    for i,part in enumerate(notes):
        blocks.append((part,35,525,DIM,50 if i else 81))
    y=529.+.35*blocks[0][1]-.5*sum(item[-1] for item in blocks)
    k=step(-.17,.53,scene.sec)
    for text,size,weight,rgb,gap in blocks:
        y+=gap
        label(c,text,x,y+10*(1-k),size,weight,rgb,.52+.48*k,cap=525.)


def field(key, action):
    """Look up an active region by its actual Page action."""
    item = info()["frames"][key]
    d = info()["geometry"][item["map"]]
    if action == "Use":
        return next(v for k,v in d.items() if k.startswith("Use("))
    if action == "api":
        action = 'Select("api")'
    if action == "tools":
        action = 'Toggle("tools", "")'
    if action not in d:
        action = f'Field("{action}")'
    return d[action]


class Camera:
    """A tracking crop of the original window, never a re-created input field.

    Rectangles in product units follow the glass zoom. Nib and cursor sizes
    stay in film units so the tip neither covers text nor shrinks away.
    """
    def __init__(self, c, key, look=(530.,362.,1.), window=(683.,148.,1147.,766.)):
        self.c, self.key, self.rect = c,key,window
        x,y,w,h=window
        cx,cy,z=look
        fit=min(w/1060,h/724)
        self.scale=k=fit*z
        # Keep the crop within the page even when zooming to an edge.
        def origin(v,extent,center):
            return (v-extent)/2 if v>=extent else min(0.,max(v-extent,v/2.-k*center))
        self.ox=x+origin(w,k*1060,cx)
        self.oy=y+origin(h,k*724,cy)
        zoom=step(1.,1.18,z)
        # A full window keeps its native shadow. At macro distances a
        # single soft lens edge makes the close-up visibly a crop.
        if zoom:
            box(c,x+3,y+19,w,h,35,0x17315c,.16*zoom,blur=25)
        c.save()
        if zoom:
            c.clipRRect(sk.RRect.MakeRectXY(R(x,y,w,h),34,34),True)
        c.drawImageRect(plate(key),R(self.ox,self.oy,1060*k,724*k),SAMPLE)
        c.restore()
        if zoom:
            box(c,x,y,w,h,34,PAPER,.82*zoom,2.6)
            box(c,x+2,y+2,w-4,h-4,32,PAPER,.42*zoom,1.3)

    def point(self,x,y):
        return self.ox+x*self.scale,self.oy+y*self.scale

    def coords(self,area):
        x,y,w,h=area
        return (*self.point(x,y),w*self.scale,h*self.scale)

    def hit(self,key):
        return self.coords(field(self.key,key))

    def target(self,action,portion=.5):
        x,y,w,h=self.hit(action)
        return x+w*portion,y+h*.55

    def circle(self,act,t,delay=.46,sec=.91,length=None,offset=0.,variant=1,tip=True,opacity=1.):
        x,y,w,h=self.hit(act)
        if length:
            w=min(length*self.scale,w)
        x+=offset*self.scale
        # Save and reset the canvas around the live stroke, not the label.
        guide(self.c,"ring",(x-12,y-9,w+24,h+19),t,delay,sec,variant,
              tip=tip,size=5.4,opacity=opacity)

    def underline(self,act,t,span,delay=.45,duration=.88,variant=2,offset=12.,tip=True):
        x,y,w,h=self.hit(act)
        guide(self.c,"line",(x+offset*self.scale,y+.8*h,span*self.scale,4.),t,
              delay,duration,variant,tip=tip,size=4.6)

    def tap(self,act,t,at=.72,portion=.5,origin=None,fade=True):
        x,y=self.target(act,portion)
        p=travel(origin or (x+90,y+108),(x,y),clamp((t-at+.69)/.67),-23)
        d=t-at
        click(self.c,x,y,d)
        a=step(-.79,-.46,d)*(1-step(.43,.78,d)) if fade else 1.
        pointer(self.c,*p,t,1.98,1.-step(.02,.135,abs(d)),a)


def track(a,b,v):
    return tuple(lerp(x,y,v) for x,y in zip(a,b))


def editor(c,scene,frame,rect=(417,347,1430,294),alpha=1.):
    image=plate(scene.lang+"/"+frame)
    c.drawImageRect(image,R(*rect),SAMPLE,paint(PAPER,alpha))


def hero(c,scene,closing=False):
    t, z = scene.sec, scene.zh
    im = "orbit" if closing else "glass"
    dur=scene.duration
    # Match the optical perspective of the desk to the launch print. It is
    # safe to start and stop this move at any language's natural pause.
    p=step(-.38,2.02,t)
    k=1.025+.149*(1-p)+.021*step(1.,dur,t)
    pic=photo(im)
    c.drawImageRect(pic,R(-1410*(k-1),-523*(k-1),1920*k,1080*k),SAMPLE)
    sweep(c, t,opacity=.68)
    c.save()
    a=step(-.13,.64,t)
    c.translate(0.,36*(1-a))
    # Place the brand with the title. The hero artwork is also used on
    # the poster, so no edition, lesson index or player UI is baked in.
    if not closing:
        label(c,"CyberHand",109,382 if z else 322,58,695,0x1b489c,a)
        words=["安装与配置"] if z else ["Install and","connect"]
        for i,word in enumerate(words):
            q=step(-.18+i*.085,.64+i*.085,t)
            x=102-18*(1-q)
            label(c,word,x,(593 if z else 484)+i*135+22*(1-q),
                  158 if z else 128,746,INK,q,cap=971.,
                  shader=grad((105.,318.),(958.,645.),[0x081434,0x112d64,0x2252ae]))
        guide(c,"line",(112,630,767,14) if z else (112,655,497,11),
              t,.72,1.02,0,size=7.8,cursor=2.35,lift=.56)
    else:
        label(c,"CyberHand",109,381,56,695,0x1b489c,a)
        label(c,"已连接" if z else "Connected",103,566,
              146 if z else 132,755,INK,a,cap=795)
        guide(c,"check",(619 if z else 935,450,107,89),t,.63,.72,0,size=10,cursor=2.1)
        # Credit the voice once, away from the moving logo and captions.
        words="曼波 · AI 合成配音" if z else "Manbo · AI-generated narration"
        label(c,words,111,716,27,540,DIM,step(.72,1.22,t))
    c.restore()
