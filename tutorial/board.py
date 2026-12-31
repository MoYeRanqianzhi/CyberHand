"""Instructional inserts, clearly separate from native application footage.

The same glass stock carries console directions, code samples and side-by-
side settings. A route through a website uses a line joining three pen marks.
It never needs a simulated web form or a device signed into an account.
"""
from functools import lru_cache
from math import sin, pi

import skia as sk

from art import (ASSETS, BLUE, DIM, INK, PAPER, R, TEAL, VIOLET, SAMPLE, box, clamp, color, grad,
                 gloss, label, lerp, paint, photo, pointer, step, stroke_title, width)
from ink import click, guide, mark, travel
from stage import section


@lru_cache(1)
def typeface():
    return sk.Typeface.MakeFromFile(str(ASSETS / "fonts" / "JetBrainsMono.ttf"))


@lru_cache(256)
def terminal_font(size):
    f = sk.Font(typeface(), size)
    f.setLinearMetrics(True)
    f.setSubpixel(True)
    f.setHinting(sk.FontHinting.kNone)
    f.setEdging(sk.Font.Edging.kAntiAlias)
    return f


def pitch(text, size, cap):
    # The cell width is measured instead of guessed. Reveal letters in
    # fixed positions, so options don't reflow as a line fills.
    unit = terminal_font(size).measureText("M")
    return min(size, size * cap / max(1., unit * len(text))) if cap else size


def mono(c, text, x, y, size=40., cap=0., rgb=INK, alpha=1., fraction=1., caret=False):
    assert text.isascii(), text
    f = terminal_font(round(pitch(text, size, cap), 3))
    n = round(len(text)*clamp(fraction))
    length = f.measureText(text[:n])
    c.drawString(text[:n], x, y, f, paint(rgb, alpha))
    if caret:
        h = f.getSize()
        box(c, x+length+3., y-.88*h, 3.2, 1.06*h, 1.5, BLUE, alpha)
    return length


def panel(c, s, rect=(682.,196.,1148.,656.), radius=49, warm=False):
    """Catch a moving glint on the top and left rims of a sheet of glass."""
    x,y,w,h = rect
    gloss(c,x,y,w,h,radius,warm=warm)
    gleam = x + (w+256)*(.5+.5*sin(s.clock*.78)) - 130
    sheen = grad((gleam-240,y),(gleam+190,y+65),
                 [(PAPER,0.),(PAPER,.29),(0xdaffff,1.),(PAPER,.3),(PAPER,0.)])
    box(c,x+.8,y+1,w-1.6,h-2,radius,PAPER,.87,3.4,shader=sheen)
    return rect


def folio(c,s,name,host,lines,tag="",accent=2,foot=None):
    """A vertical itinerary for actions outside the CyberHand window."""
    t,z=s.sec,s.zh
    eyebrow=tag or ("获取密钥" if z else "Get your key")
    section(c,s,name,eyebrow,host,"",foot or ("开发者控制台" if z else "Developer console"))
    x,y,w,h=panel(c,s)
    x+=101
    y+=142
    # Lay out the complete route on arrival. A single animated mark
    # leads the viewer through it at the pace of the spoken sentence.
    count=len(lines)
    gap=(h-267)/(count-1)
    ends=(s.duration-.88) / count
    c.drawLine(x+24,y+48,x+24,y+gap*(count-1)-48,paint(0x92b4ea,.60,2.3))
    for j,word in enumerate(lines):
        sec=.36+j*ends
        active=step(sec-.28,sec+.16,t)
        yy=y+j*gap
        if j:
            portion=step(sec-.83,sec+.11,t)
            c.drawLine(x+24,yy-gap+48,x+24,yy-gap+48+(gap-96)*portion,paint(BLUE,.73,2.4))
        c.drawCircle(x+24,yy,47.,paint(PAPER,.94))
        c.drawCircle(x+24,yy,46.5,paint(0x79ace7,.5,2.))
        mark(c,("one","two","three")[j],(x+7,yy-21,35,41),active,t,j,5.)
        label(c,word,x+115,yy+17,49,615,INK,.52+.48*active,cap=w-286)
        if j==accent:
            tw=min(width(word,49,615),w-286)
            guide(c,"line",(x+116,yy+37,tw,6),t,sec+.11,min(.91,ends*.78),s.seed%5,size=5.8)
        elif j<accent and t<sec+ends-.50:
            # A single nib travels down the line, never two independent
            # cursor sprites holding over adjacent items.
            q=step(sec-.12,sec+.55,t)
            alpha=step(sec-.32,sec+.03,t)*(1-step(sec+ends-.98,sec+ends-.51,t))
            pos=travel((x+101,yy-50),(x+47,yy+24),q,-22.)
            pointer(c,*pos,t,1.65,.52,alpha)


def spread(c,s,title,rows,focus=-1,small="",terminal=False,columns=None):
    """A full-width comparison print with two to four aligned rows.

    The address column stays large enough to compare a prefix, region or
    domain. Long explanations belong in the subtitles and handout.
    """
    t,z=s.sec,s.zh
    label(c,title,99,245,65,719,INK,cap=1250)
    if small:
        label(c,small,1821,239,29,590,BLUE,align=1,cap=502)
    n=len(rows)
    x,y,w,h=panel(c,s,(91.,310.,1736.,552.),44.)
    border=columns or 533.
    dy=(h-54)/n
    for i,(a,b) in enumerate(rows):
        yy=y+27+(i+.5)*dy
        at=.55+i*max(.75,(s.duration-1.72)/n)
        k=step(at-.53,at+.45,t)
        if i:
            c.drawLine(x+59,yy-.5*dy,x+w-59,yy-.5*dy,paint(0x87a9d2,.35,1.5))
        label(c,a,x+60,yy+13,39,610,DIM,.85+.15*k,cap=border-116)
        u=x+border
        if terminal:
            tw=mono(c,b,u,yy+14,40,w-border-74,INK,.77+.23*k)
        else:
            tw=label(c,b,u,yy+15,44,620,INK,.78+.22*k,cap=w-border-77)
        if focus==i:
            guide(c,"line",(u-1.,yy+36,min(tw, w-border-106),7.),t,
                  min(s.duration*.58,at+.33),1.03,i,size=5.5)
        if focus<0:
            guide(c,"check",(u-72,yy-19,39,33),t,at,.47,i,
                  tip=t<at+.96, size=5.1,lift=.12)


def command(c,s,title,rows,note="",*,enter=True,emphasis=None,copy=None,delay=.6):
    """Typeset actual commands and stdout, never a desktop screenshot.

    The notes and release script share the same unwrapped strings. A
    bracket or arrow can therefore target a precise substring by offset.
    """
    z,t=s.zh,s.sec
    label(c,title,98,258,65,725,INK,cap=1240)
    label(c,copy or ("终端" if z else "Terminal"),1820,249,30,620,BLUE,align=1,cap=526)
    n=len(rows)
    sheet=(90.,331.,1740.,440. if n>1 else 344.)
    if not note and n==2:
        sheet=(90.,314.,1740.,532.)
    x,y,w,h=panel(c,s,sheet,47.)
    line=(h-42)/n
    for i,(src,out) in enumerate(rows):
        y1=y+21.+line*(.5+i)+(14. if not out else -25.)
        start=delay+i*min(2.83,(s.duration-delay-.46)/n)
        span=min(1.17,.5+len(src)*.024) if enter else 0.
        f=step(start,start+span,t) if enter else 1.
        if i:
            c.drawLine(x+58,y+21+line*i,x+w-58,y+21+line*i,paint(0x8aa4c4,.35,1.45))
        # Offset the prompt outside the command. A viewer copying from a
        # paused frame never has to guess if it belongs to the invocation.
        xx=x+144
        p=pitch(src,54 if n==1 else 46,w-228)
        label(c,"›",x+66,y1+1,62,580,BLUE)
        mono(c,src,xx,y1,p,fraction=f,caret=enter and start-.26<t<start+span+.27)
        if out:
            # On the final CLI example the narration first explains the
            # model argument, then directs the viewer to the reply field.
            shown = max(start+span+.17, s.duration*.64) if emphasis else start+span+.17
            alpha=step(shown,shown+.34,t) if enter else 1.
            mono(c,out,xx,y1+80,38,w-245,TEAL,alpha)
        if emphasis and emphasis[0]==i:
            _,word=emphasis
            idx=src.index(word)
            adv=terminal_font(p).measureText("M")
            guide(c,"line",(xx+adv*idx,y1+19,adv*len(word),7),t,
                  max(1.08,start+span+.46),.88,s.seed%5,size=5.6)
        elif out:
            at=start+span+.65 if enter else 2.07+i*2.5
            guide(c,"check",(x+w-159,y1+38,58,43),t,at,.54,i,
                  tip=t<at+.92,lift=.14,size=6.)
    if note:
        label(c,note,106,y+h+88,36,552,DIM,cap=1692)


def editor_insert(c,s,after,heading,action="",when=.38,submit=False,extra=""):
    """Present the editor as a single optical object, at native proportions."""
    from stage import editor
    t,d,z=s.sec,s.duration,s.zh
    x,y,w=141.,380.,1638.
    if heading:
        label(c,heading,960.,292,70,717,INK,align=.5,cap=1642)
    a=step(-.23,1.01,t)
    y+=27*(1-a)
    leap=d*when
    cut=leap+.13
    editor(c,s,"welcome" if t<cut and after!="welcome" else after,(x,y,w,w*640/3120))
    if action:
        tw=label(c,action,960.,826,43,605,BLUE,align=.5,cap=1480)
        if extra:
            label(c,extra,960.,889,31,500,DIM,align=.5,cap=1535.)
    if after=="welcome":
        guide(c,"ring",(x+91,y+69,w-182,182.),t,.82,1.25,s.seed%4,size=5.2)
        return
    pt=(x+w*.193,y+w*.098)
    if t<cut+.85:
        pos=travel((pt[0]+259,pt[1]+88),pt,(t-leap+.79)/.73,-36.)
        pointer(c,*pos,t,2.,1.-step(0.,.18,abs(t-leap)),
                step(.02,.39,t)*(1.-step(cut+.26,cut+.85,t)))
        click(c,*pt,t-leap)
    # Pressing Enter activates the keyboard command. Only a task draft
    # gets a click on Send. Slash suggestions have different behavior.
    if submit:
        when=max(cut+1.83,d-.75)
        q=(x+w*.894,y+w*.096)
        p=travel((x+w*.583,y+w*.127),q,(t-when+1.06)/1.02,-65.)
        pointer(c,*p,t,2.,1.-step(0.,.14,abs(t-when)),step(when-1.07,when-.74,t))
        click(c,*q,t-when)
    elif action:
        guide(c,"line",(960.-tw*.5,846,tw,5),t,max(cut+1.39,d*.65),.82,0,size=5.2)
