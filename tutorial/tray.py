"""Point at real Harness menus without imitating an operating system shell.

The icon uses the product's pixel function with high-DPI coverage. The popup
and preferences are high-DPI product surfaces. Only the surrounding teaching
text, locator and pen marks are composed here.
"""
from functools import lru_cache

import skia as sk
from PIL import Image

import art
from art import BLUE, DIM, INK, PAPER, R, SAMPLE, box, clamp, label, paint, plate, pointer, step
from board import panel
from ink import click, guide, travel
from providers import WHOLE, key
from stage import Camera, editor, section


@lru_cache(12)
def icon(pixels):
    # Downsample the analytical print once per shot size. Bilinear sampling
    # a 1024px diagonal directly at 160px skips entire rows of the keyline.
    # Pillow filters RGBA in premultiplied space, then returns straight alpha.
    with Image.open(art.NATIVE/"tray-icon.png") as original:
        image=original.resize((pixels,pixels),Image.Resampling.LANCZOS)
    return sk.Image.frombytes(image.tobytes(),(pixels,pixels),sk.ColorType.kRGBA_8888_ColorType,
                              sk.AlphaType.kUnpremul_AlphaType).makeRasterImage()


def point(c,s,origin,dest,when,span=.79,opacity=1.):
    offset=s.sec-when
    loc=travel(origin,dest,clamp((offset+span)/span),-29.)
    click(c,*dest,offset)
    pointer(c,*loc,s.sec,2.05,1.-step(.02,.16,abs(offset)),
            opacity*step(-span-.16,-span+.17,offset)*(1-step(.27,.62,offset)))


def badge(c,s,x,y,size,when=None):
    # The locator and the popup share the same mark. Show a small amount
    # of click travel without changing the pointer's contact position.
    n=(1.-step(.035,.16,abs(s.sec-when))) if when else 0.
    r=size*(.5-.022*n)
    pixels=max(1,round(size*c.getTotalMatrix().getScaleX()))
    c.drawImageRect(icon(pixels),R(x-r,y-r,2*r,2*r),SAMPLE)
    if when:
        point(c,s,(x+size*1.43,y+size*.44),(x+size*.17,y+size*.14),when)


def popup(c,s,view,at=None,origin=None,*,slide=0.,cx=1261.,cy=525.,zoom=2.1):
    """Resolve positions from Panel::contents, including short submenus."""
    name=s.lang+"/tray-"+view
    img=plate(name)
    unit=img.width()/338.
    w,h=338.*zoom,img.height()/unit*zoom
    x,y=cx-w/2+slide,cy-h/2
    c.drawImageRect(img,R(x,y,w,h),SAMPLE)
    top,row,selected=art.info()["tray"][name]
    assert top<selected<img.height()/unit
    # Land between the text and the right-aligned chevron or shortcut.
    target=(x+w*.79,y+zoom*selected)
    if at:
        point(c,s,origin or (target[0]+89.,target[1]+133.),target,at)
    return x,y,zoom,selected,row


def find(c,s):
    z,t,d=s.zh,s.sec,s.duration
    label(c,"找到托盘图标" if z else "Find the tray icon",100,241,72,708,INK)
    # Focus on the real mark. The chevron is a locator, deliberately
    # separated from the icon so it cannot look like part of CyberHand.
    panel(c,s,(96,309,687,548),49)
    badge(c,s,440.,551.,190.)
    label(c,"CyberHand",440,740,49,655,INK,align=.5)
    guide(c,"ring",(308,418,271,267),t,d*.17,.98,1,size=6.4,lift=.18)
    label(c,"Windows",906,442,54,686,BLUE)
    label(c,"任务栏右下角" if z else "By the clock",906,553,62,695,INK)
    a=step(.47*d,.57*d,t)
    box(c,909,638,101,95,25,PAPER,.73*a)
    stroke=paint(INK,a,5.5)
    c.drawLine(941,693,960,674,stroke)
    c.drawLine(960,674,979,693,stroke)
    label(c,"显示隐藏的图标" if z else "Show hidden icons",1046,698,41,590,DIM,a,cap=727)
    guide(c,"arrow",(1120,804,-103,-75),t,d*(.787 if z else .712),.69,1,size=6.5,lift=.1)


def show(c,s):
    z,t,d=s.zh,s.sec,s.duration
    at=(.664 if z else .708)*d
    a=step(at+.04,at+.65,t)
    label(c,"macOS",318,319,48,640,BLUE,align=.5)
    label(c,"菜单栏" if z else "Menu bar",318,408,55,674,INK,align=.5)
    label(c,"Linux",1602,319,48,640,BLUE,align=.5)
    label(c,"桌面面板" if z else "Desktop panel",1602,408,55,674,INK,align=.5)
    # A primary click shows the input itself. Opening the menu here
    # would teach a second, unnecessary click.
    badge(c,s,960.,359.,163.,at)
    if t<at:
        label(c,"单击图标" if z else "Click the icon",960,657,57,648,INK,align=.5)
        guide(c,"line",(837,686,246,6),t,d*.365,.67,1,tip=t<at-1.,size=5.)
    if a:
        editor(c,s,"welcome",(154,523+92*(1-a),1612,1612*640/3120),a)


def settings(c,s):
    z,t,d=s.zh,s.sec,s.duration
    a,b=(.283*d,.465*d) if z else (.244*d,.387*d)
    if t<a+.12:
        section(c,s,"Windows","右键单击" if z else "Right-click","托盘图标" if z else "Tray icon")
        badge(c,s,1255.,516.,180.,a)
    elif t<b+.12:
        section(c,s,"Windows","设置" if z else "Settings")
        # Before the cursor moves, the first row is selected by default.
        popup(c,s,"show" if t<b-.44 else "settings",b)
    else:
        section(c,s,"Windows","设置" if z else "Settings",
                "快捷键" if z else "Keyboard shortcuts","选择麦克风" if z else "Choose microphone")
        x,y,k,row,step_y=popup(c,s,"preferences",zoom=1.81)
        for i,n in enumerate((47.,85.) if z else (121.,130.)):
            at=d*((.591,.719) if z else (.64,.831))[i]
            guide(c,"line",(x+21.*k,y+(row+i*step_y+11)*k,n*k,3.),t,
                  at,.53,i,tip=at-.18<t<at+.58,size=4.65,lift=.07)


def manage(c,s):
    z,t,d=s.zh,s.sec,s.duration
    a,b=.501*d,.819*d
    if t<a+.13:
        section(c,s,"托盘菜单" if z else "Tray menu","主模型" if z else "Model")
        popup(c,s,"show" if t<a-.46 else "model",a)
    elif t<b+.13:
        section(c,s,"主模型" if z else "Model","配置渠道\n与模型" if z else "Manage providers\nand models")
        # The popup is replaced in place by the product, not on an
        # invented second screen. Retain the Back row before moving down.
        popup(c,s,"back" if t<b-.46 else "manage",b,zoom=2.78,
              slide=62.*(1.-step(a+.13,a+.58,t)))
    else:
        setup(c,s,entering=True)


def setup(c,s,entering=False):
    z,t=s.zh,s.sec
    section(c,s,"CyberHand","模型配置" if z else "Model setup",
            "添加渠道" if z else "Add provider")
    cam=Camera(c,key(s,"openai","start"),WHOLE)
    if not entering:
        cam.circle("NewProvider",t,.68,.88,variant=1)


def draw(c,s,op):
    {"find":find,"show":show,"settings":settings,"model":manage,"panel":setup}[op](c,s)
