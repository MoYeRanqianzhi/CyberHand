"""The artist's camera. Sub-frame exposure is centered on brush contact.

This is a performed time-lapse. It has a real substrate and several
thousand trajectories. No external art or image-reveal operation occurs.
The optical iris follows the wrist before crossing the body, slowing over
the eye and pulling back to precisely the editing monitor's 16:9 gate.
"""
from functools import lru_cache
from math import pi, sin, cos
import numpy as np
from scipy.interpolate import PchipInterpolator

from timeline import (CACHE, HERE, ROOT, EDITOR, REEL, NATIVE, mix, choose,
                      clamp, ease, ramp, window, key, arc)
from camera import picture
from paint import BLACK, BLUE
from rooms import wallpaper
from inputs import SUBMIT
from pigment import Press
from arrival import SPECTRUM


@lru_cache(64)
def spline(keys):
    a=np.array(keys)
    return PchipInterpolator(a[:,0],a[:,1:])


def path(t,*keys):
    return tuple(spline(keys)(max(keys[0][0],min(keys[-1][0],t))))


def prism(c):
    t=c.n
    i=min(99,max(0,c.index))
    def load():
        file=CACHE/"prism"/"master"/f"{i:03}.png"
        if not file.exists() and c.proof:
            staged=CACHE/"prism"/"chroma"
            file=min(staged.glob("???.png"),key=lambda p:abs(int(p.stem)-i))
            c.uncut.add("prism")
        return picture(file)
    plate=c.lib.play("prism",i,load)
    clear=ease(t,77,100)
    c.start(still=1,scale=1.2-.20*clear)
    c.layer(plate,960,540,1921,1081,a=1.-clear)
    enter=ease(t,9,28)
    exit=ease(t,73,98)
    if t>=9:
        k=.60+.40*enter+.39*exit
        a=ramp(t,10,19)*(1.-ramp(t,79,93))
        c.text(960,531-34*exit,"CyberHand",131,BLACK,704,"c","brand",track=-6.8,d=6,
               scale=k,a=a,defocus=(1-enter)*9+exit*8)


def prompt(c,name):
    """The moving type, attachment and light are the Harness framebuffer.
    Keep all outside graphics clear of its full 3120 by 640 pixel readback.
    """
    t=c.n-EDITOR[name][0]
    end=ease(t,135,150)
    intro=ease(t,0,11)
    with wallpaper(c,name):
        c.start(still=1,scale=1+.04*(1-intro+end))
        c.camera(960,540+21*(1-intro),1.-.09*(1-intro)+.03*end)
        c.native(name,alpha=intro*(1.-end*.69))
    c.camera()
    top={
        "paint":("让 AI 直接操作电脑。","Let AI use your computer."),
        "show":("从素材，到发布会现场。","From raw files to the stage."),
        "buy":("新店开张，先比价。","A new shop needs lighting."),
        "build":("它还写代码。","It writes code, too.")
    }[name]
    a=ramp(t,1,17)*(1.-end)
    c.text(960,267+35*(1.-intro),c.L(*top),c.L(79,83),BLACK,c.L(663,643),a=a,d=4)
    # Readable keycaps sit on a separate optical plane from the actual
    # painter, and vanish before the pointer enters the input region.
    tip={
        "paint":("Alt  +  X", "Alt  +  X"),
        "show":("Ultrahand   ·   并行协作","Ultrahand   ·   Parallel tasks"),
        "buy":("",""),
        "build":("持续模式","Persistent mode")
    }[name]
    if name=="paint":
        b=window(t,0,12,48,66)
        for label,x,w in [("Alt",882,148),("X",1044,119)]:
            press=window(t,7,12,18,25)
            with c.place(x,838+(1-b)*23+7*press,1-.037*press,alpha=b):
                c.box(0,8-press*6,w,96,"#8ca2c8",r=24,shadow=22,a=.7)
                c.glass(0,0,w,96,r=24,dye=.56,frost=10,thickness=11,shadow=10)
                c.text(0,-1,label,40,BLACK,621)
    elif name!="buy":
        c.text(960,824+19*(1.-intro),c.L(*tip),41,"#0c2856",627,a=a)
    x,y=arc(t,87,125,(1788,873),(1576,558),56.)
    c.pointer(x,y,2.94,a=ramp(t,85,104)*(1.-end),hit=(t-SUBMIT)/60.)


def move(t):
    # These are page coordinates, magnification and three camera angles.
    # The return at frame 650 is shared by the editing suite's first ray.
    return path(t,
        (0,1218,463,4.95,-.31,.29,-.152),(19,1179,428,4.26,-.22,.23,-.12),
        (42,1029,326,3.08,.07,.18,.066),(76,657,327,2.19,.26,.069,.117),
        (91,591,404,1.93,.23,.021,.099),(113,735,680,1.86,.12,-.103,.014),
        (146,1197,732,1.77,-.22,-.14,-.079),(173,1330,716,1.70,-.241,-.195,-.123),
        (208,927,521,.904,.154,.11,.044),(228,917,535,.80,.20,.128,.064),
        (259,949,522,.871,-.05,.049,-.022),(286,1063,343,2.52,-.37,.23,-.154),
        (309,920,278,3.72,-.423,.35,-.141),(338,716,278,3.07,-.14,.189,-.07),
        (356,695,329,2.45,.034,.021,.015),(378,928,346,2.15,.35,-.17,.101),
        (401,1164,395,3.23,.389,-.29,.111),(420,1221,402,4.68,.258,-.206,.071),
        (448,1230,405,5.98,.091,-.083,.017),(456,1231,404,6.19,.04,-.028,.003),
        (476,1232,435,4.36,-.042,.057,-.041),(498,1185,513,2.17,-.116,.085,-.054),
        (530,954,541,1.268,-.064,-.048,-.036),(569,960,540,1.095,.051,.019,.014),
        (635,960,540,1.001,.0,.0,.0),(650,960,540,1.,.0,.0,.0))


def lead(c,t,sheet,zoom):
    """Follow the large pull even when the hatching underneath is busy."""
    live=sheet.status(t)
    # Place the solo pen slightly ahead on its lead-in. The pressure
    # ring always uses the same center as the paint and fades on lift.
    if t<3:
        live["red"]=(1227+(3-t)*.64,493+(3-t)*1.44,1.4,1.,False)
    # Order the minor brushes first, then the hero so a second texture
    # upload can never evict the live cursor under the macro lens.
    priority=["red","blue","pupil","foam"]
    labels={"blue-silk":"foam","red-silk":"scale","red-edge":"ink","blue-edge":"leaf",
            "blue-fin":"foam","red-fin":"red","scale":"scale","ink":"ink",
            "red-row":"red","blue-row":"blue","leaf":"leaf"}
    for name in sorted(live,key=lambda who:who in priority):
        x,y,rad,a,down=live[name]
        if a<=.001:continue
        hero=(name=="red" and t<107) or (name=="blue" and 107<=t<188) or name in ["pupil","foam"]
        if t>395 and name not in ["pupil","leaf","foam"]:continue
        if t<89 and name!="red":a*=ramp(t,42,67)
        if name[:5]=="river":a*=.76
        k=(3.15 if hero else 1.90)/zoom**.69
        if name=="pupil":k=.87
        if down and a>.015:
            r=max(3./zoom,min(rad,19./zoom))
            c.box(x,y,r*2,r*2,"#002641",r=r,stroke=1.7/zoom,a=.44*a)
            c.box(x,y,2*r+1.4/zoom,2*r+1.4/zoom,"#fffdf4",r=r+.7/zoom,stroke=.92/zoom,a=.73*a)
        if hero:
            c.pointer(x,y,k,phase=t/60,a=a)
        else:
            role=labels.get(name,"foam" if name.startswith("river") else name)
            badge=window(t,183,213,252,278)>.62 and not name.startswith("river")
            c.pointer(x,y,k,role=role,badge=badge,a=a*.95)


def water(c):
    t=c.n-REEL["water"]
    n=c.index-REEL["water"]
    if not hasattr(c,"atelier"):
        c.atelier=Press(c.ctx,density=2 if c.w<2200 else 3)
    press=c.atelier
    x,y,k,yaw,pitch,roll=move(t)
    # Develop only the paper area seen by a macro lens. A 6x close-up
    # receives over 12 samples per design unit even on the curved approach.
    # No texture is enlarged from a previously photographed frame.
    u,v,m,*_=move(n)
    crop=min(1.,1.56/m)
    w,h=1920*crop,1080*crop
    left=min(1920-w,max(0,u-w*.5))
    top=min(1080-h,max(0,v-h*.5))
    region=(left,top,w,h)
    # A single table pose per video frame preserves fine hairlines. The
    # surrounding moving camera is integrated over its full shutter.
    ink=press.print(n,region)
    c.start(still=.33,scale=1.22,base="#bcd9e9",shine=.28)
    focus=.0064*min(1.,max(0.,k-.84))
    c.camera(x,y,k,yaw,pitch,roll,focus,lens=2100.)
    if 138<t<298:
        # These controls are a photograph of the accompanying offline
        # drawing player. Its transparent paper window fits the same sheet.
        plate=CACHE/"drawing"/(c.lang+"-desk.png")
        if plate.exists():
            c.layer(plate,960,540,2208,1242,r=32,shadow=59,gloss=.173)
            if 178<=n<=276:
                folder=plate.parent/(plate.parent/"selected.txt").read_text(encoding="utf-8")
                strip=c.lib.play("slider",n,lambda:picture(folder/f"{c.lang}-{n}.png"))
                c.layer(strip,960,1120.5,2208,81,gloss=.1)
        elif c.proof:
            c.uncut.add("atelier")
            c.box(960,540,2208,1242,"#f9fbff",r=32,shadow=59)
        else:
            raise FileNotFoundError(plate)
    c.layer(ink,left+w*.5,top+h*.5,w,h,r=.0)
    lead(c,n,press.sheet,k)
