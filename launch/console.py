"""Artwork for the professional edit workspace in the film-within-the-film.

The UI is an editorial reconstruction. Its monitor, filmstrips, sound
summaries, superimposed title and tracks share the same clips. No footage
is sampled from either of the old edit workspaces.
"""
from math import sin,cos,pi
from functools import lru_cache
import numpy as np
import soundfile as sf
from PIL import Image

from continuity import CACHE, ROOT, OPTICS, RATE, FPS, REEL, choose
from paint import Page, BLACK, BLUE, SUB, MUTED, HAIR, PURPLE, RED, TEAL, photo, gradient
from arrival import window_controls
from sheets import slide_back, slide_print

W,H=2400,1460
VX,VY,VW,VH=1213,428.5,1296,729
X0=214
SPEED=3.78
TITLE_IN=207
AMBER="#ffb540"
WHITE="#f2f5fb"
BRIGHT="#c7cfdb"
DARK="#1d2129"
BAR="#292d38"
MID="#333945"
RULER="#8c98a8"
LIT="#9acfff"
EDGE="#0e1219"
REDLINE="#ff655c"
MINT="#57f8c9"
LABELS=(("字幕","Titles"),("叠化","Overlay"),("画面","Picture"),("音乐","Score"),("音效","Foley"))
ROW=(988,1043,1120,1235,1342)
HEIGHT=(47,61,90,84,70)
NEG_FRAMES=(0,33,62,96,111,143,165,192,220,261,285,313,337)


def tc(f):
    n=max(0,int(f))
    return f"{n//216000:02}:{n//3600%60:02}:{n//60%60:02}:{n%60:02}"


def time_text(lang,done):
    return choose(lang,"20:00","8 PM") if done else choose(lang,"19:00","7 PM")


def pool(p,lang):
    L=lambda z,e:choose(lang,z,e)
    p.box(0,56,539,795,DARK)
    p.box(0,56,539,51,BAR)
    p.text(28,82,L("媒体池","Media pool"),21,WHITE,610)
    for j,ico in enumerate(["search","grid","hamburger","more"]):
        p.icon(ico,349+j*49,81,22,LIT if j==1 else BRIGHT)
    p.icon("folder",31,140,21,AMBER)
    p.text(51,140,L("发布会","Launch"),19,BRIGHT)
    p.icon("right",149,140,16,RULER)
    p.text(172,140,L("开场素材","Opening sequence"),19,WHITE,555)
    thumb=L(["折光.mp4","灯带.mp4","舞台.png","标题.png","报名人数.png","议程.png","开场曲.wav","落点.wav"],
            ["Prism.mp4","Loop.mp4","Stage.png","Title.png","Signups.png","Agenda.png","Score.wav","Hit.wav"])
    sources=[photo(0),photo(337),photo(62),slide_back(lang,0),slide_print(lang),slide_back(lang,1)]
    for i,name in enumerate(thumb):
        x=24+253*(i%2)
        y=181+164*(i//2)
        if i==1:p.box(x-4,y-4,241,139,None,4,LIT,2.2)
        if i<6:
            p.fit(sources[i],x,y,232,131,2)
        else:
            p.box(x,y,232,131,"#123d40" if i==6 else "#183250",2)
            p.fit(waveform(lang,i-6),x+5,y+9,222,113)
        p.icon("movie" if i<2 else "picture" if i<6 else "wave",x+11,y+147,18,"#66bdff" if i<6 else MINT)
        p.text(x+31,y+147,name,16,BRIGHT,520)
        if i<2:p.dot(x+216,y+146,4,MINT)


def inspector(p,lang):
    L=lambda z,e:choose(lang,z,e)
    x=1889
    p.box(x,56,511,795,DARK)
    p.box(x,56,511,51,BAR)
    p.text(x+24,82,L("检查器","Inspector"),21,WHITE,610)
    p.icon("more",2369,81,21,BRIGHT)
    for j,s in enumerate(L(["视频","音频","效果","字幕"],["Video","Audio","Effects","Text"])):
        p.text(x+70+j*119,136,s,19,WHITE if j==3 else RULER,590,"m")
    p.box(x+372,160,111,3,LIT)
    p.line(x,164,2400,164,EDGE,2)
    p.icon("expand",x+24,200,16,BRIGHT)
    p.text(x+49,200,L("标题","Title"),20,WHITE,600)
    p.icon("text",x+463,200,23,LIT)
    p.box(x+23,232,465,125,"#12161e",6,"#50596c",1)
    p.text(x+45,265,L("周五晚","Friday"),24,BRIGHT,520)
    for i,label in enumerate(L(["字体","字重","字号","字距","颜色","位置","缩放"],
                               ["Font","Weight","Size","Tracking","Color","Position","Scale"])):
        y=404+i*54
        p.text(x+33,y,label,18,BRIGHT)
        p.box(x+169,y-17,277,34,"#141920",5,"#394151")
        value=["Inter","Semi Bold","110","−3.0","","#122342","1.000"][i]
        if i==4:p.box(x+176,y-11,146,22,"#153885",3,"#b5c4e4")
        elif i==5:
            p.text(x+184,y,"X    134       Y    654",16,WHITE,500,face="mono")
        else:p.text(x+181,y,value,17,WHITE,510)
        if i<2:p.icon("expand",x+423,y,16,BRIGHT)
        else:
            p.dot(x+468,y,4,None,RULER,1)
            if i in [2,3,6]:p.box(x+320,y-2,113,4,"#465161",2);p.dot(x+353,y,5,BRIGHT)
    p.line(x+12,770,2388,770,EDGE,2)
    p.icon("right",x+23,800,17,BRIGHT)
    p.text(x+47,800,L("阴影","Drop shadow"),19,BRIGHT)
    p.box(x+392,790,51,21,MID,11)
    p.dot(x+405,800,8,BRIGHT)


def console(lang):
    L=lambda z,e:choose(lang,z,e)
    p=Page(W,H,EDGE,2.5)
    p.box(0,0,W,53,"#272b34")
    p.icon("movie",32,26,24,LIT)
    p.text(63,26,L("发布会   /   开场片","Launch   /   Opener"),21,WHITE,600)
    for i,s in enumerate(L(["媒体","剪辑","调色","混音","交付"],["Media","Edit","Color","Mix","Deliver"])):
        if i==1:p.box(987+i*104,7,103,39,"#424955",5)
        p.text(1038+i*104,26,s,18,WHITE if i==1 else RULER,550,"m")
    window_controls(p,2271,26,True)
    pool(p,lang)
    inspector(p,lang)
    p.box(543,55,1342,796,"#111419")
    p.text(1861,821,"UHD    60 fps",17,BRIGHT,500,"r")
    for i,icon in enumerate(["left","back","play","next","right"]):
        p.icon(icon,VX+(i-2)*69,821,26,WHITE)
    p.icon("sound",1592,821,21,BRIGHT)
    p.line(1624,821,1701,821,RULER,2)
    p.dot(1663,821,5,LIT)
    p.box(0,856,W,598,"#20242d")
    p.box(0,856,W,64,BAR)
    p.icon("movie",28,888,22,LIT)
    p.text(52,888,L("时间线 01","Timeline 01"),19,WHITE,620)
    p.icon("expand",181,888,19,BRIGHT)
    p.line(213,868,213,906,"#454c5c")
    for i,icon in enumerate(["grid","penpoint","left","right","dial","sliders","lock","eye","wave","more"]):
        p.icon(icon,797+i*61,887,23,LIT if i in [1,6] else BRIGHT)
    p.icon("minus",1886,889,19,BRIGHT)
    p.line(1910,889,2052,889,"#646e81",3)
    p.dot(1966,889,7,BRIGHT)
    p.icon("plus",2078,889,20,BRIGHT)
    p.icon("sliders",2159,889,22,BRIGHT)
    p.icon("grid",2215,889,23,BRIGHT)
    p.icon("more",2368,889,24,BRIGHT)
    p.box(0,923,2259,59,"#252b35")
    # Six frames per small tick. Mark every second on the real 60 Hz scale.
    for j in range(91):
        x=X0+j*SPEED*6
        if x>=2258:break
        p.line(x,981,x,981-(16 if j%10==0 else 10 if j%5==0 else 5),RULER,1.1)
        if j%10==0:p.text(x+3,946,f"00:{j//10:02}",16,BRIGHT,500,face="mono")
    for i,((a,b),y,h) in enumerate(zip(LABELS,ROW,HEIGHT)):
        p.box(0,y,2254,h,BAR if i%2 else "#262c36")
        p.box(0,y,207,h,"#333945")
        p.box(10,y+h/2-14,39,28,"#385071" if i<3 else "#185455",4)
        p.text(29,y+h/2,["V3","V2","V1","A1","A2"][i],16,"#d7f0ff",600,"m","mono")
        p.text(63,y+h/2,L(a,b),15,WHITE,500)
        p.icon("lock",145,y+h/2,17,RULER)
        p.icon("eye" if i<3 else "sound",181,y+h/2,18,BRIGHT)
    p.line(0,1221,2253,1221,"#4c5261",2)
    p.box(0,1426,W,34,"#242934")
    p.box(220,1437,1122,9,"#626b7a",5)
    p.box(2260,923,140,500,DARK)
    p.text(2330,951,L("主控","Main"),17,WHITE,550,"m")
    for j in range(20):
        y=988+j*20
        p.line(2273,y,2285,y,RULER)
        if j%2==0:p.text(2295,y,f"{-j*3}",13,RULER,face="mono")
    for x in (2331,2360):
        p.box(x,982,24,389,"#10141b",3)
    p.text(2343,1397,"L",14,BRIGHT,600,"m")
    p.text(2371,1397,"R",14,BRIGHT,600,"m")
    return p


def filmstrip(lang):
    """Long 338-frame picture strip, sampled from its source negative."""
    p=Page(338*SPEED,59,"#557790",3)
    for i,index in enumerate(NEG_FRAMES):
        x=i*p.w/len(NEG_FRAMES)
        stop=(i+1)*p.w/len(NEG_FRAMES)
        p.fit(photo(index),x,0,stop-x-2,59,crop=True)
    return p


@lru_cache(2)
def sound_take(index):
    # Show the actual two stems under the opening shot. Key presses in
    # the localized input takes sit on their own, separate dubbing bus.
    filename=("ensemble.wav","effects.wav")[index]
    data,rate=sf.read(CACHE/"sound"/filename,dtype="float32")
    assert rate==RATE
    return data


@lru_cache(2)
def stereo_envelope(index):
    data=sound_take(index)
    start=REEL["intro"]*RATE//FPS
    # Each horizontal sample covers 200 audio samples. A movie frame thus
    # owns four envelope pixels. This makes alignments movable by one frame.
    clip=data[start:start+525*(RATE//FPS)]
    return np.abs(clip).reshape(-1,200,2).max(axis=1)


def waveform(lang,index):
    env=stereo_envelope(index)
    p=Page(len(env),56,d=1.5)
    col=("#6ce7c5","#66b9ed")[index]
    for j in range(2):
        y=15+j*27
        for i,height in enumerate(env[:,j]):
            h=min(13.,.62+(height*19.)**.95)
            p.line(i,y-h,i,y+h,col,1.)
    return p
