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


def mast(c, scene):
    z = scene.zh
    # Deliberately separated from the product's controls: a folio,
    # lesson number, chapter heading, bilingual edition and chapter index.
    name = scene.chapter[scene.lang]
    color1 = 0x0b2950
    x = 91
    a = label(c,"CyberHand",x,84,33,740,color1)
    c.drawLine(x+a+27,59,x+a+27,86,paint(DIM,.52,1.45))
    x += a+55
    num = "01    安装与配置" if z else "01    Installation and setup"
    x += label(c,num,x,83,25,620,color1)+37
    c.drawCircle(x,74,3.8,paint(BLUE,.85))
    label(c,name,x+27,83,25,545,DIM,cap=1375-x)
    label(c,scene.name,1825,83,23,560,DIM,align=1.)
    # The progress line is local to this chapter. It never doubles as a
    # playback control in the product surface.
    box(c,90,108,1738,2,1,PAPER,.68)
    u=clamp(scene.section)
    box(c,90,107,1738*max(u,.005),3.7,1.9,BLUE,.84,
        shader=grad((90,106),(110+1738*u,106),[0x3467df,0x5486ff,0x00aede,0x7e50f7]))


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


def section(c, scene, over, title, value="", note="", subtext="", line=False, x=94.):
    """A short, fixed reading order. Use two text lines instead of badges."""
    t = scene.sec
    k = step(-.23,.74,t)
    alpha = .32+.68*k
    c.save()
    c.translate(0,15*(1-k))
    z=scene.zh
    if over:
        label(c, over, x, 309, 30, 645, BLUE, cap=503.)
    lines=title.split("\n")
    y0=427. if len(lines)==1 else 402.
    for i,part in enumerate(lines):
        label(c,part,x-3,y0+i*81,72 if z else 69,720,INK,alpha,cap=523)
    yy=540. if len(lines)==1 else 583.
    if value:
        tw=label(c,value,x,yy,43 if z else 42,605,0x133983,cap=528.)
        if line:
            guide(c,"line",(x-2,yy+12,min(tw+3,509),9),t,start=.59,duration=.87,
                  size=4.8,cursor=1.5,variant=scene.seed%5)
    if note:
        y1=yy+(107. if value else 3.)
        for i,part in enumerate(note.split("\n")):
            label(c,part,x,y1+i*50,33,515,DIM,cap=515)
    if subtext:
        label(c,subtext,x,803.,27,605,TEAL,cap=525)
    c.restore()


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


def exposed(c, scene, closing):
    """Keep the AI credit clear of the small glass cursors on the last print."""
    words = "曼波  ·  AI 合成配音" if scene.zh else "Manbo  ·  AI-generated narration"
    y = 779 if closing else 898
    if closing:
        box(c, 78, y-36, width(words,24,540)+39, 55, 27, PAPER, .84)
    label(c, words, 97, y, 24, 540, DIM)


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
    label(c,"CyberHand",95,151,42,740,INK,a)
    if not closing:
        label(c, "第一课    /    中国话" if z else "LESSON  01    /    English",
              98, 335, 32,630,BLUE,a)
        words=["安装与配置"] if z else ["Install and","connect"]
        h=151 if z else 118
        for i,word in enumerate(words):
            q=step(-.05+i*.085,.89+i*.085,t)
            x=90-19*(1-q)
            label(c, word, x, (547 if z else 494)+i*127+31*(1-q),
                  h,745,INK,q,cap=1025.,
                  shader=grad((112.,320.),(972.,660.),[0x081434,0x112d64,0x2252ae]))
        label(c,"从安装到第一句回复" if z else "From setup to your first reply",
              98,684 if z else 728,52 if z else 43,520,DIM,step(.2,1.21,t))
        guide(c,"line",(103,575,715,14) if z else (95,644,440,11),t,.93,1.18,0,size=7.8,cursor=2.35)
    else:
        label(c,"已连接" if z else "Connected",92,540,146 if z else 132,755,INK,a,cap=820)
        label(c,"接下来，让它教你。" if z else "Now ask it to show you how.",
              98,641,48,535,DIM,a,cap=826)
        guide(c,"check",(615 if z else 861,411,122,105),t,.91,.75,0,size=11,cursor=2.1)
    c.restore()
    exposed(c,scene,closing)
