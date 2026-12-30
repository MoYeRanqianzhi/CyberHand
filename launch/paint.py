"""High-density ink, symbols and measured typography for production artwork.

Layout coordinates use a 1920 by 1080 design space. Larger type, small
callouts and in-camera crops get additional raster samples. The native
editor and cursor take a separate path and never call these helpers.
"""
from functools import lru_cache
from pathlib import Path
import math
import os
import re

import numpy as np
from PIL import Image, ImageDraw, ImageFont, ImageColor, ImageOps

from continuity import INK, HAND, ROOT, OPTICS

BLACK = "#101c33"
BLUE = "#1558c8"
TEAL = "#057b6a"
SUB = "#546681"
MUTED = "#75849a"
HAIR = "#d5deea"
MILK = "#f6f9fe"
COLD = "#ecf3ff"
RED = "#ce4047"
GOLD = "#c95716"
PURPLE = "#754acb"
FONTS=Path(os.getenv("WINDIR","C:/Windows"))/"Fonts"
RESAMPLE=Image.Resampling.LANCZOS


def face_for(s):
    return "zh" if any(ord(ch)>0x269f for ch in s) else "en"


@lru_cache(256)
def font(face,size,weight):
    if face=="mono":
        return ImageFont.truetype(str(FONTS/("consolab.ttf" if weight>=600 else "consola.ttf")),size)
    file={"en":HAND/"assets"/"fonts"/"Inter.ttf",
          "zh":FONTS/"NotoSansSC-VF.ttf",
          "brand":INK/"assets"/"Manrope.ttf"}[face]
    f=ImageFont.truetype(str(file),size)
    f.set_variation_by_axes([30,weight] if face=="en" else [weight])
    return f


def metrics(s,pt,weight=500,face=None,tracking=0,d=3):
    ft=font(face or face_for(s),round(pt*d),weight)
    return ft.getlength(s)/d+(len(s)-1)*tracking


@lru_cache(128)
def rgb(code):
    return ImageColor.getrgb(code)


def gradient(w,h,stops,vertical=False):
    x=np.linspace(0.,1.,h if vertical else w)
    p,c=zip(*stops)
    values=np.array([rgb(hex_)[:3] for hex_ in c])
    result=np.uint8(np.round(np.stack([np.interp(x,p,r) for r in values.T],axis=-1)))
    return Image.fromarray(result[:,None] if vertical else result[None]).resize((w,h))


def fitted(image,w,h,at=(.5,.5)):
    return ImageOps.fit(image,(round(w),round(h)),RESAMPLE,centering=at)


@lru_cache(14)
def photo(num):
    file=OPTICS/"eight"/f"{num:04}.png"
    with Image.open(file) as im:
        return im.convert("RGB")


class Page:
    def __init__(self,w=1920,h=1080,paper=None,d=2):
        self.w,self.h,self.d=w,h,d
        self.im=Image.new("RGB" if paper else "RGBA",self.q(w,h),paper)
        self.draw=ImageDraw.Draw(self.im)

    def q(self,*args):
        return tuple(round(x*self.d) for x in args)

    def box(self,x,y,w,h,fill,r=0,rim=None,stroke=1):
        if min(w,h)<=0:
            return
        rect=self.q(x,y,x+w,y+h)
        self.draw.rounded_rectangle(rect,round(min(r,w/2,h/2)*self.d),fill,rim,
                                    max(1,round(stroke*self.d)))

    def dot(self,x,y,r,color,edge=None,width=1):
        self.draw.ellipse(self.q(x-r,y-r,x+r,y+r),color,edge,max(1,round(width*self.d)))

    def arc(self,x,y,r,a,b,color,width=1):
        self.draw.arc(self.q(x-r,y-r,x+r,y+r),a,b,color,max(1,round(width*self.d)))

    def path(self,points,color=BLACK,width=1,fill=None,cap=False):
        pts=[self.q(x,y) for x,y in points]
        if fill is not None:
            self.draw.polygon(pts,fill)
        if color:
            self.draw.line(pts,color,max(1,round(width*self.d)),joint="curve")
            if cap:
                for x,y in (points[0],points[-1]):
                    self.dot(x,y,width*.48,color)

    def line(self,x,y,u,v,ink=HAIR,width=1):
        self.path([(x,y),(u,v)],ink,width)

    def text(self,x,y,s,pt,col=BLACK,weight=500,align="l",face=None,track=0,maxw=None):
        s=str(s)
        if not s:
            return 0.
        f=font(face or face_for(s),round(pt*self.d),weight)
        w=f.getlength(s)/self.d+(len(s)-1)*track
        if maxw and w>maxw+.15:
            return self.text(x,y,s,pt*maxw/w-.14,col,weight,align,face,track*maxw/w,maxw)
        if not track:
            self.draw.text(self.q(x,y),s,col,f,anchor=align+"m")
        else:
            # Apply tracking once per glyph while preserving pair kerning.
            x=x-{"l":0.,"m":.5,"r":1.}[align]*w
            for i,glyph in enumerate(s):
                if glyph.isspace():
                    continue
                offset=(f.getlength(s[:i+1])-f.getlength(glyph))/self.d
                self.draw.text(self.q(x+offset+track*i,y),glyph,col,f,anchor="lm")
        return w

    def fit(self,src,x,y,w,h,r=0,at=(.5,.5),crop=False):
        pic=src.im if isinstance(src,Page) else src
        if crop:
            pic=fitted(pic,*self.q(w,h),at)
        elif pic.size!=self.q(w,h):
            pic=pic.resize(self.q(w,h),RESAMPLE)
        mask=pic.getchannel("A") if "A" in pic.mode else None
        if r:
            corner=Image.new("L",pic.size,0)
            ImageDraw.Draw(corner).rounded_rectangle((0,0,pic.width-1,pic.height-1),self.d*r,255)
            if mask:
                from PIL import ImageChops
                corner=ImageChops.multiply(mask,corner)
            mask=corner
        self.im.paste(pic,self.q(x,y),mask)

    def icon(self,name,x,y,size,col=BLACK,width=1.65):
        """Vector paths for the fictional work documents. The same small
        path vocabulary recurs at the different scales of the edit suite.
        """
        k=size/24
        def point(a,b):
            return x+(a-12)*k,y+(b-12)*k
        def line(*ps,st=width,fill=None):
            pts=[point(a,b) for a,b in zip(ps[::2],ps[1::2])]
            self.path(pts,col if st else None,st*k,fill,cap=True)
        def dot(a,b,r,filled=True):
            self.dot(*point(a,b),r*k,col if filled else None,col,width*k)
        def rect(a,b,w,h,r=2,fill=None):
            self.box(*point(a,b),w*k,h*k,fill,r*k,col,width*k)
        if name=="check":line(4,12,9,17,20,6,st=width*1.2)
        elif name=="expand":line(4,9,12,16,20,9)
        elif name=="left":line(15,4,7,12,15,20)
        elif name=="right":line(9,4,17,12,9,20)
        elif name=="up":line(4,15,12,7,20,15)
        elif name=="x":line(5,5,19,19);line(19,5,5,19)
        elif name=="plus":line(12,3,12,21);line(3,12,21,12)
        elif name=="minus":line(3,12,21,12)
        elif name=="more":
            for a in (5,12,19): dot(a,12,1.65)
        elif name=="hamburger":
            for b in (6,12,18):line(4,b,20,b)
        elif name=="search":dot(10,10,7,False);line(15,15,21,21)
        elif name=="star":
            a=np.arange(11)*math.pi/5-math.pi/2
            r=np.where(np.arange(11)%2==0,10.,4.9)
            line(*np.column_stack((12+np.cos(a)*r,12+np.sin(a)*r)).ravel())
        elif name=="external":line(5,19,19,5);line(6,5,19,5,19,18)
        elif name=="arrow":line(3,12,21,12);line(14,5,21,12,14,19)
        elif name=="download":line(12,2,12,16);line(6,10,12,16,18,10);line(3,16,3,21,21,21,21,16)
        elif name=="play":line(6,3,21,12,6,21,6,3,st=0,fill=col)
        elif name=="next":line(4,5,15,12,4,19,4,5,st=0,fill=col);line(18,5,18,19,st=2.4)
        elif name=="back":line(20,5,9,12,20,19,20,5,st=0,fill=col);line(6,5,6,19,st=2.4)
        elif name=="pause":line(8,5,8,19,st=4);line(16,5,16,19,st=4)
        elif name=="clock":dot(12,12,9,False);line(12,6,12,12,17,15)
        elif name=="picture":rect(2,3,20,18,3);dot(8,9,1.5);line(3,18,8,13,12,16,16,11,22,17)
        elif name=="table":
            rect(2,3,20,18);line(3,9,21,9);line(3,15,21,15);line(9,4,9,20)
        elif name=="slides":
            rect(2,3,20,14);line(12,17,12,21);line(8,21,16,21);line(6,13,10,9,13,12,18,7)
        elif name=="chart":
            line(3,3,3,21,22,21)
            for j,b in enumerate([13,7,10,4]):line(7+4*j,b,7+4*j,17,st=2.4)
        elif name=="folder":line(2,5,9,5,12,8,22,8,22,20,2,20,2,5);line(3,10,21,10)
        elif name=="file":line(5,2,14,2,20,8,20,22,5,22,5,2);line(14,2,14,8,20,8);line(8,12,16,12);line(8,16,15,16)
        elif name=="movie":
            rect(2,3,20,18);line(7,3,7,21);line(17,3,17,21)
            for b in (9,15):line(2,b,7,b);line(17,b,22,b)
        elif name=="wave":
            for i,b in enumerate([2,5,9,4,7,2]):line(2+4*i,12-b,2+4*i,12+b,st=2.15)
        elif name=="mail":rect(2,4,20,16,3);line(3,6,12,13,21,6)
        elif name=="calendar":
            rect(3,4,18,17,3);line(3,10,21,10);line(7,2,7,7);line(17,2,17,7);line(8,14,11,14)
        elif name=="code":line(7,6,2,12,7,18);line(17,6,22,12,17,18);line(14,3,10,21)
        elif name=="shell":rect(2,3,20,18);line(6,8,10,12,6,16);line(12,16,17,16)
        elif name=="lock":rect(5,10,14,11,3);self.arc(*point(12,9),5*k,180,360,col,width*k);dot(12,15,1)
        elif name=="mobile":rect(6,2,12,20,3);line(10,18.5,14,18.5)
        elif name=="web":
            dot(12,12,10,False);line(3,12,21,12)
            self.draw.ellipse(self.q(*point(8,2),*point(16,22)),None,col,round(width*k*self.d))
        elif name=="grid":
            for a in (3,14):
                for b in (3,14):rect(a,b,7,7,1)
        elif name=="text":line(4,7,4,4,20,4,20,7);line(12,4,12,20);line(8,20,16,20)
        elif name=="pen":line(3,21,5,14,17,2,22,7,10,19,3,21);line(14,5,19,10)
        elif name=="penpoint":line(4,4,17,8,20,16,16,20,8,17,4,4);line(5,5,11,11);dot(12,12,1.2)
        elif name=="issue":dot(12,12,9,False);dot(12,12,2)
        elif name=="pull":dot(5,5,2,False);dot(5,19,2,False);dot(19,19,2,False);line(5,7,5,17);line(19,17,19,6,12,6);line(15,3,12,6,15,9)
        elif name=="branch":line(6,6,6,17);dot(6,4,2,False);dot(6,20,2,False);dot(18,5,2,False);line(6,15,13,14,18,10,18,7)
        elif name=="tag":line(3,3,13,3,22,12,12,22,3,13,3,3);dot(8,8,1.7)
        elif name=="eye":line(2,12,6,7,12,5,18,7,22,12,18,17,12,19,6,17,2,12);dot(12,12,3,False)
        elif name=="sliders":
            for b,a in [(5,7),(12,17),(19,10)]:line(3,b,a-2,b);line(a+2,b,21,b);dot(a,b,2,False)
        elif name=="sound":
            line(2,9,7,9,12,4,12,20,7,15,2,15,2,9)
            for r in (5,9):self.arc(*point(12,12),r*k,-55,55,col,max(1,width*k))
        elif name=="dial":
            for a in range(24):
                ang=math.pi*a/12
                line(*(c for rad in (5,10.5) for c in (12+rad*math.cos(ang),12+rad*math.sin(ang))),st=1.25)
        else:
            raise KeyError(name)


def word(s,pt,weight=550,face=None,track=None,d=3,ink="white",stops=None):
    """A single baseline, optically cropped. The GPU can now track the
    invisible bearing exactly as it follows an object from one page to another.
    """
    face=face or face_for(s)
    if track is None:
        track=-pt*({"en":.036,"zh":.023,"brand":.043}.get(face,0.) if pt>=45 else 0.)
    w=metrics(s,pt,weight,face,track,d)
    page=Page(w+.57*pt,pt*1.85,d=d)
    page.text(pt*.23,.9*pt,s,pt,ink,weight,"l",face,track)
    box=page.im.getbbox()
    if not box:
        raise ValueError(repr(s))
    image=page.im.crop(box)
    if stops:
        color=gradient(*image.size,stops)
        color.putalpha(image.getchannel("A"))
        return color
    return image


def glyph(name,col="white"):
    p=Page(32,32,d=6)
    p.icon(name,16,16,27,col,1.65)
    return p.im
