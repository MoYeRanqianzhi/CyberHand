"""One plotted image from the workbook selection to the projection booth.

The application sheet, Excel drag, slide sorter, LED texture and handout
all use the very same 12 samples. The characteristic colour follows the
upper silhouette only. Every fine line below it is a reflection in the
fill, never a second data series. The final interval is called out because
it contributes the largest observed increase, not an extrapolated peak.
"""
from functools import lru_cache

import numpy as np
from PIL import Image, ImageDraw
from scipy.interpolate import PchipInterpolator

from paint import Page, rgb
from sheets import SIGNUPS, SCREEN
from timeline import choose

W,H=SCREEN
D=4
LEFT,RIGHT,BASE,SPAN=70.,971.,517.,374.
HOURS=np.arange(6,18)
X=np.linspace(LEFT,RIGHT,len(SIGNUPS))
Y=BASE-SPAN*np.array(SIGNUPS)/2500.
CURVE=PchipInterpolator(X,Y)
DELTA=np.diff(SIGNUPS)
assert len(HOURS)==len(X)==12 and np.argmax(DELTA)==10 and DELTA[-1]==410
DEEP="#0b204b"
QUIET="#435576"
SAPPHIRE="#1d48de"
STOPS=((0.,"#02aeac"),(.31,"#0295e4"),(.57,"#185fff"),
       (.81,"#4831ee"),(.949,"#8639ec"),(1.,"#bb3ed7"))


def field(u,stops):
    v,cols=zip(*stops)
    return np.stack([np.interp(u,v,s) for s in np.array(
        [rgb(c) for c in cols]).T],axis=-1).astype(np.float32)


@lru_cache(1)
def paper():
    # The top is almost paper-white. Keep ambient tint behind both large
    # numbers low, even where the LED floor and edge lights add a blue cast.
    p=Page(W,H,"#fbfdff",D)
    x=np.arange(W*D,dtype=np.float32)[None,:]/(D*W)
    y=np.arange(H*D,dtype=np.float32)[:,None]/(D*H)
    fall=np.exp(-((x-.92)/.31)**2-((y-.50)/.58)**2)
    glint=np.exp(-((x-.09)/.48)**2-((y-.81)/.36)**2)
    glow=np.empty((H*D,W*D,3),np.uint8)
    for k,(a,b,c) in enumerate(((252,16,29),(253,17,4),(255,0,2))):
        glow[:,:,k]=np.round(a-b*fall-c*glint)
    p.im=Image.fromarray(glow)
    p.draw=ImageDraw.Draw(p.im)
    for n in [500,1000,1500,2000]:
        y=BASE-SPAN*n/2500.
        # Shorten the upper rules to keep the counter's negative space.
        p.line(LEFT if n<=1500 else 533,y,RIGHT,y,"#dce6f6",.91)
        p.text(1053,y,f"{n:,}",18,QUIET,517,"r")
    p.line(LEFT,BASE,RIGHT,BASE,"#afc1e1",1.38)
    p.text(1053,BASE,"0",18,QUIET,520,"r")
    for i,(x,n) in enumerate(zip(X,HOURS)):
        p.line(x,BASE,x,BASE+7,"#9fb1d0",1.26)
        p.text(x,557,f"{n:02}:00",18.4 if i!=11 else 20,
               QUIET if i!=11 else SAPPHIRE,520 if i!=11 else 681,"m",track=-.2)
    return p.im


@lru_cache(1)
def current():
    """Shade a dispersive cross-section in curve coordinates at 4x.

    Distance is measured in the local normal direction so the rim doesn't
    get thinner during the 374- and 410-person climbs. Keep the knots and
    derivative analytic. Interpolate monotone cubics only between samples.
    """
    x=(np.arange(W*D,dtype=np.float32)+.5)/D
    x0=np.clip(x,LEFT,RIGHT)
    y0=CURVE(x0).astype(np.float32)
    norm=np.sqrt(1.+CURVE.derivative()(x0).astype(np.float32)**2)
    u=(x0-LEFT)/(RIGHT-LEFT)
    ink=field(u,STOPS)
    out=np.array(paper())
    def bell(a):return np.exp(-a*a)
    # Tiles avoid a 4K x layers x colour channels floating-point allocation.
    for i in range(0,H*D,112):
        y=(np.arange(i,min(i+112,H*D),dtype=np.float32)[:,None]+.5)/D
        if y.max()<Y[-1]-45 or y.min()>BASE+8:continue
        v=(y-y0)/norm
        s=np.clip((y-y0)/(BASE-y0),0,1)
        weight=np.clip(.5+D*(y-y0),0,1)*np.clip(.5+D*(BASE-y),0,1)*(x==x0)
        # Vary the path length through the glass with viewing angle. A
        # smooth ripple fans into many closely spaced ribbons at the foot.
        ray=s*(.62+.35*u)+.086*np.sin(8*u+2*s)-.057*np.cos(16*u-3*s)
        light=.33*bell((ray-.15)/.039)+.37*bell((ray-.368)/.078)
        light+=.24*bell((ray-.59)/.091)+.24*bell((ray-.804)/.068)
        distance=np.maximum(0,y-y0)
        strandPhase=(distance**.91)*1.23+5*s*np.cos(12*u+3.*s)
        strands=(.5+.5*np.cos(strandPhase))**5
        density=(.058+.87*(1-s)**.98)*(1-light*.66)+.035*strands
        body=field(u-.177*s+.038*np.sin(7*s+u*5),STOPS)
        shine=.38*bell((v-6.)/1.58)+.18*bell((v-10.)/1.31)
        shine+=(.104*strands+.21*bell((ray-.287)/.021))*np.sqrt(1.-s)
        upper=.18*bell((v+4.)/10.)
        rim=np.clip(.5+D*(3.48-np.hypot(x0-x,v)),0,1)
        for k in range(3):
            bg=out[i:i+len(y),:,k]
            fill=body[:,:,k]+(255.-body[:,:,k])*shine
            value=bg+(fill-bg)*weight*density
            value+=upper*(ink[:,k]-value)*bell((x-x0)/12.)
            edge=ink[:,k]*(.78+.125*bell(v/2.))
            edge+=(255.-edge)*(.37*bell((v+1.31)/.72)+.14*bell((v-2.)/.98))
            value+=(edge-value)*rim
            bg[:]=np.uint8(np.clip(value+.5,0,255))
    p=Page(W,H,"white",D)
    p.im=Image.fromarray(out)
    p.draw=ImageDraw.Draw(p.im)
    for i,(x,y) in enumerate(zip(X[:-1],Y[:-1])):
        col=tuple(int(v) for v in field(i/11.,STOPS))
        p.dot(x,y,4.97,"white",col,2.05)
    x,y=X[-1],Y[-1]
    p.dot(x,y,24,None,"#ceacf5",1.1)
    p.dot(x,y,14.9,"#ffffff","#f0daff",1.)
    p.dot(x,y,10.1,"#9233dc")
    p.dot(x-2,y-2,4.6,"#b448ea")
    return p.im


@lru_cache(5)
def head(lang,index):
    p=Page(526,282,d=D)
    L=lambda a,b:choose(lang,a,b)
    # A compact triad of rising strokes repeats the material palette at
    # the beginning of the reading path, far from the end annotation.
    for i,(height,col) in enumerate([(16,"#00b6c7"),(26,"#166bf5"),(36,"#6546ee")]):
        x=67+i*12
        p.line(x,89,x+height*.24,89-height,col,7.6)
    p.text(120,73,L("累计报名人数","Total signups"),30,DEEP,624,track=-.84)
    width=p.text(54,183,f"{SIGNUPS[index]:,}",145,DEEP,631,track=-4.5)
    if lang=="zh":p.text(75+width,210,"人",38,DEEP,603)
    return p.im


@lru_cache(2)
def increase(lang):
    p=Page(W,190,d=D)
    p.text(861,77,choose(lang,"近一小时新增","In the last hour"),24,QUIET,560,"r",track=-.45)
    p.text(865,135,f"+{DELTA[-1]}",65,"#6334cb",647,"r",track=-1.68)
    p.line(884,Y[-1],946,Y[-1],"#9761e4",1.93)
    return p.im


@lru_cache(4)
def chart(lang,filled=True):
    p=Page(W,H,"#fbfdff",D)
    if filled:
        p.im=current().copy()
        for ink in (head(lang,-1),increase(lang)):
            p.im.paste(ink,mask=ink.getchannel("A"))
    p.draw=ImageDraw.Draw(p.im)
    if not filled:
        # Keep the drag target unoccupied until the mouse is released.
        # A pale insertion well reads clearly even under the moving paper.
        p.box(44,42,W-88,H-84,"#f3f7ff",8,"#d4e2f5",1.7)
        p.icon("chart",W/2,H/2,89,"#b6c9ec")
    return p


def blank_sheet(lang):
    return paper()


def drawn_sheet(lang):
    return current()


def observation(t):
    """Hold one hourly reading throughout an exposure.

    The arc is animated at subframe times. Its head can cross a data
    point halfway through the shutter interval. Showing both values in
    one exposure superimposes unrelated glyphs at frames 3290, 3313 and
    3347. Sample the count at the centre of the frame and keep the camera
    and luminous rim moving at full temporal resolution.
    """
    from timeline import ease
    centre=LEFT+(RIGHT-LEFT)*ease(round(t),81,172)
    return int(np.searchsorted(X,centre,side="right")-1)


def trace(c,t):
    """Draw the paper in the current parent transform, in layout units.

    Pin the counter to completed observations. The leading light can travel
    continuously while the counter never invents intermediate registrations.
    Switch to exactly the final composite once the callout has landed.
    """
    from arrival import asset
    from timeline import ramp,window,ease
    if t>=191:
        c.layer(asset(c,chart,True),0,0,W,H)
    else:
        c.layer(asset(c,blank_sheet),0,0,W,H)
        f=ease(t,81,172)
        x=LEFT+f*(RIGHT-LEFT)
        cursor=x-W*.5
        y=float(CURVE(x))-H*.5
        k=observation(t)
        c.layer(asset(c,drawn_sheet),0,0,W,H,wipe=min(1,(x+34*ramp(t,166,177))/W),
                a=ramp(t,72,81))
        c.layer(asset(c,head,int(k)),263-W*.5,141-H*.5,526,282,a=ramp(t,72,82))
        # The counter reaches 2,480 at t=172. Give the hand its own path
        # away from the annotation before the last-hour figure lights up.
        c.layer(asset(c,increase),0,95-H*.5,W,190,a=ramp(t,176,190))
        strength=window(t,71,86,169,182)
        if strength:
            for radius,alpha in [(28,.061),(20,.124),(13,.59),(7.1,1.)]:
                c.dot(cursor,y,radius,"white",a=strength*alpha)
    pulse=window(t,167,178,179,201)
    if pulse:c.dot(RIGHT-W*.5,Y[-1]-H*.5,17+38*ramp(t,167,201),
                   "#ae39ec",stroke=1.9,a=pulse*.56)
    select=window(t,72,86,266,279)
    if select:
        c.box(0,0,W,H,SAPPHIRE,stroke=2.15,a=select)
        for x in (-W*.5,0,W*.5):
            for y in (-H*.5,0,H*.5):
                if x or y:
                    c.dot(x,y,6.74,SAPPHIRE,a=select)
                    c.dot(x,y,4.9,"white",a=select)
