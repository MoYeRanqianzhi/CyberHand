"""The launch goes live and the operator turns back to the Rust workspace.

The code, test invocation, large pointer prints and test receipt are inputs
to this shoot. The reconstructed editing gesture is not a claim about the
historical author of those lines. The final release stays explicitly Draft.
"""
from functools import lru_cache
from pathlib import Path
from hashlib import sha256
from math import cos, sin, pi
import json
import re
import subprocess

import moderngl as gl
import numpy as np
from PIL import Image

from continuity import (REEL, EDITOR, CACHE, ROOT, NATIVE, choose, ease, ramp, key,
                        clamp, arc, window, mix, read, site, FPS, original,
                        BASELINE, PRODUCT, REPO, URL, EDITOR_REV)
from camera import shader
from paint import (Page, BLUE, SUB, MUTED, TEAL, BLACK, MILK, COLD, RED, HAIR, GOLD,
                   PURPLE, photo, gradient, metrics, rgb)
from arrival import asset, SPECTRUM, OCEAN, type_take, window_controls, dial
from inspect_site import syntax
from test_take import SOURCE, TEST, CHECK

LINES=original(SOURCE).splitlines()
assert LINES[123].strip()=="blend([0, 0], rgba(PEARL, 1.));"
assert LINES[186].strip()=="assert_eq!(a.last(), b.last());"
assert f"fn {CHECK}()" in LINES[175]


def event_wall(lang):
    p=Page(1920,1080,"#e9f3ff",2)
    p.fit(photo(337),0,0,1920,1080)
    p.text(125,390,"CyberHand",95,BLACK,685,face="brand",track=-3.8)
    p.text(131,521,choose(lang,"新品发布会","Product launch"),78,BLACK,625,track=-2)
    p.text(133,682,choose(lang,"周五晚","Friday"),55,SUB,542)
    p.line(347,650,347,709,"#84a1c4",2)
    p.text(391,676,choose(lang,"20:00","8 PM"),117,BLUE,666,track=-4)
    return p


def stage(c,t):
    c.start()
    if "stage" not in c.instructions:
        c.instructions["stage"]=c.full(shader("stage.frag"))
    p,mesh=c.instructions["stage"]
    p["clock"]=t/FPS,.31+.69*ramp(t,0,16)
    p["programme"]=0
    asset(c,event_wall).use(0)
    c.ctx.enable_only(gl.NOTHING)
    mesh.render(gl.TRIANGLES,vertices=3)
    c.again()
    c.box(960,540,1920,1080,"#f0f7ff",a=.89*(1-ramp(t,-1,12))+.85*ease(t,72,85))


def dev_heading(c,t):
    # Reserve the left of the Cycles negative. Each line is drawn from
    # glyphs only after the active highlight has passed behind its first word.
    c.start()
    c.layer(c.negative_frame("glass",c.index-REEL["brand"]),960,540,1920,1080)
    for j,(s,y) in enumerate([(c.L("开发 CyberHand，","We use CyberHand"),490),
                              (c.L("也用 CyberHand。","to build CyberHand."),609)]):
        a=window(t,20+10*j,54+10*j,206+3*j,225+3*j)
        c.text(140,y+34*(1-a),s,c.L(90,89),BLACK,c.L(648,690),"l",face=c.L("zh","brand"),
               track=c.L(-3.,-4.4),maxw=1000,a=a,stops=SPECTRUM if j else None)


@lru_cache(1)
def proof():
    path=CACHE/(CACHE/"source.txt").read_text(encoding="utf-8").strip()
    receipt=read(path/"take.json")
    assert receipt["archive"]==EDITOR_REV and receipt["source"]==SOURCE
    assert receipt["sha256"]==sha256(original(SOURCE).encode()).hexdigest()
    assert receipt["command"]==TEST
    return receipt


@lru_cache(1)
def file_names():
    files=subprocess.check_output(["git","ls-tree","--name-only",BASELINE+":crates/harness/src"],
                                  cwd=ROOT,encoding="utf-8").splitlines()
    pos=files.index("pointer.rs")
    return [s for s in files if s.endswith(".rs") and abs(files.index(s)-pos)<=12][:18]


def workspace(lang):
    """A light IDE with an actual file listing from the reference tree."""
    L=lambda z,e:choose(lang,z,e)
    p=Page(2032,1190,"#ffffff",2)
    p.box(0,0,2032,62,"#eaf0f8")
    p.icon("code",33,31,30,BLUE)
    for i,s in enumerate(L(["文件","编辑","选择","查看","转到","运行"],["File","Edit","Selection","View","Go","Run"])):
        p.text(68+91*i,30,s,17,BLACK,498)
    p.box(662,11,701,39,"#f8fbff",9,"#ccd9e8")
    p.icon("search",909,30,19,SUB)
    p.text(935,30,"CyberHand",18,BLACK,570)
    window_controls(p,1903,31)
    p.box(0,62,354,1079,"#f7f9fc")
    p.box(0,62,70,1079,"#edf1f7")
    for i,icon in enumerate(["file","search","branch","play","grid","sliders"]):
        p.icon(icon,35,105+66*i,31,BLACK if not i else MUTED)
    p.box(0,76,4,56,BLUE)
    p.text(96,93,L("资源管理器","EXPLORER"),16,SUB,575)
    p.icon("more",319,92,21,SUB)
    for i,s in enumerate(["CyberHand","crates","harness","src"]):
        p.icon("expand",95+i*16,149+i*41,15,SUB)
        p.icon("folder",120+i*16,149+i*41,20,BLUE)
        p.text(139+i*16,149+i*41,s,19,BLACK,625 if i==0 else 507)
    for i,s in enumerate(file_names()):
        y=321+i*40
        if s=="pointer.rs":p.box(72,y-20,280,39,"#dbeaff")
        p.text(176,y,"R",16,GOLD,690,"m")
        p.text(199,y,s,17,BLUE if s=="pointer.rs" else BLACK,540,maxw=149)
    p.line(354,62,354,1142)
    p.box(355,62,1677,54,"#f0f4f9")
    p.box(355,62,221,54,"white")
    p.box(355,62,221,3,BLUE)
    p.text(376,89,"R",18,GOLD,640)
    p.text(402,89,"pointer.rs",20,BLACK,600)
    p.icon("x",548,89,17,SUB)
    p.text(606,89,"Cargo.toml",18,SUB,530)
    p.icon("play",1901,89,24,TEAL)
    p.icon("expand",1929,89,14,SUB)
    p.icon("more",1986,89,23,SUB)
    p.text(382,142,"crates   /   harness   /   src   /   pointer.rs",19,SUB,518)
    p.line(355,170,2032,170)
    p.box(0,1142,2032,48,"#e8f1ff")
    p.icon("branch",27,1166,20,BLUE)
    p.text(52,1166,"CyberHand",17,BLACK,579)
    p.text(1987,1166,"Spaces: 4       UTF-8       LF       Rust",17,BLACK,555,"r")
    # A minimap of the same Rust file. Line lengths and blank lines come
    # from that file rather than synthetic bands.
    for i,line in enumerate(LINES):
        if not line.strip():continue
        x=1881+(len(line)-len(line.lstrip()))*1.32
        p.line(x,192+i*4.1,min(2012,x+len(line.strip())*1.32),192+i*4.1,
               "#86a9d4" if "fn " in line or "let " in line else "#c4d3e3",2)
    return p


START_X=107
GAP=39
POINT=25
BLOCKS=((113,133),(175,194))


def code_page(lang,index):
    first,last=BLOCKS[index]
    page=Page(1510,873,"white",3)
    for num in range(first,last+1):
        y=41+(num-first)*GAP
        source=LINES[num-1]
        page.text(73,y,str(num),19,MUTED,490,"r","mono")
        if num in [184,185,186,187] and index:continue
        advance=syntax(page,START_X,y,source,POINT)
        assert advance<page.w-2,(num,advance,page.w)
    return page


def writing(lang,num):
    source=LINES[num-1]
    p=Page(1470,42,d=4)
    syntax(p,0,21,source,POINT)
    return p


WRITING={184:(135,166),185:(173,209),186:(216,256),187:(267,301)}


def write_count(t,num):
    a,b=WRITING[num]
    # The indent belongs to the line and does not consume a separate key
    # press. Reveal no partial glyphs at a low-resolution frame boundary.
    line=LINES[num-1]
    before=len(line)-len(line.lstrip())
    return before+int((len(line)-before)*ramp(t,a,b)+.5)


def rust(c,t):
    c.layer(asset(c,workspace),1016,595,2032,r=19,shadow=53)
    script=int(c.index>=REEL["coding"]+119)
    n0=BLOCKS[script][0]
    with c.place(355,175):
        c.layer(asset(c,code_page,script),755,436.5,1510,873)
        if script==0:
            v=window(t,9,36,92,119)
            v0=41+GAP*(124-n0)
            c.box(755,v0,1506,39,BLUE,a=v*.076)
            c.box(439,v0,458,39,BLUE,a=v*.124)
            c.box(87,v0,4,39,BLUE,a=v)
            c.pointer(*arc(t,3,77,(972,721),(436,v0+13),49),2.21,"code",a=window(t,6,30,97,119))
        else:
            for num,(begin,end) in WRITING.items():
                if t<begin:continue
                y=41+GAP*(num-n0)
                text=LINES[num-1]
                i=write_count(t,num)
                w=metrics(text[:i],POINT,510,"mono",d=4)
                c.layer(asset(c,writing,num),START_X+735,y,1470,wipe=w/1470)
                # Keep a single caret through the pauses between lines.
                if t<WRITING.get(num+1,(326,))[0]:c.box(START_X+w+1,y,2.4,27,BLUE)
                c.box(88,y,4,39,TEAL,a=ramp(t,begin+9,end+4))
            c.box(596,509,514,39,TEAL,a=.11*ramp(t,295,318),r=4)
    c.box(1949,737 if not script else 948,148,90,BLUE,a=.09,r=3)


def print_probe(c,i):
    def load():
        data=np.fromfile(NATIVE/f"probe-{i:03}.rgba",np.uint8).reshape(2048,2048,4)
        assert data[1024,1024].tolist()==[245,255,255,255]
        return data
    return c.lib.get(("probe",i),load)


def probe(c,t):
    # The left view is the reference sample. Let the right run in real
    # time to the second sample, landing on the sound of the detent.
    # Hold each product time throughout the shutter so the stopwatch and
    # its corresponding RGBA frame are never blended between instants.
    c.start(still=.38,soft=4)
    c.camera(960,540,.917+.066*ramp(t,0,146),-.031+.061*ramp(t,0,154),.013,-.018,.009)
    a=window(t,-2,22,152,180)
    c.text(960,134,c.L("流光在动，落点不动。","The light moves. The tip stays put."),
           74,BLACK,656,maxw=1676,a=a)
    for i,x in enumerate([535,1385]):
        v=window(t,i*23-2,i*23+25,152+i*3,181+i*3)
        with c.place(x,544+76*(1-v),alpha=v):
            c.glass(0,0,726,545,r=68,thickness=27,dye=.48,frost=9,shadow=41)
            px,py=-151,-151
            c.line(-315,py,311,py,BLUE,1.6,a=.41)
            c.line(px,-215,px,215,BLUE,1.6,a=.41)
            c.dot(px,py,13,BLUE,stroke=2.4)
            c.text(px-29,py-28,"[0, 0]",25,BLUE,600,"r","mono")
            index=i*max(0,min(39,c.index-7229))
            c.layer(print_probe(c,index),px,py,16*64,16*64)
            c.text(293,212,f"{index/60:.2f} s",28,SUB,570,"r","mono")
    c.text(960,939,"assert_eq!(a.last(), b.last());",43,BLUE,600,face="mono",
           a=window(t,47,79,159,181))

def test_panel(lang):
    rec=proof()
    lines=rec["lines"]
    assert "running 1 test" in lines
    p=Page(1834,573,"#fafdff",2.5)
    p.box(0,0,1834,76,"#e8f0fd")
    p.icon("shell",43,38,34,BLUE)
    p.text(85,38,"Terminal",27,BLACK,617)
    p.text(260,38,"CyberHand",25,SUB,515,"l","mono")
    p.icon("plus",1685,38,26,SUB)
    p.icon("expand",1730,38,19,SUB)
    p.icon("more",1782,38,28,SUB)
    p.text(54,151,">",39,TEAL,610,face="mono")
    p.text(54,247,"running 1 test",31,SUB,550,face="mono")
    p.text(54,321,next(line for line in lines if line.startswith("test pointer::")),29,
           BLACK,510,face="mono",maxw=1722)
    p.line(53,395,1779,395)
    status=next(line for line in lines if line.startswith("test result:"))
    p.text(54,470,status,31,TEAL,635,face="mono",maxw=1726)
    return p


def test(c,t):
    a=ramp(t,0,17)
    c.start(still=.79,soft=4)
    c.camera(960,540,.922+.069*ease(t,-7,155),.109-.114*ease(t,-15,147),
             .045,-.032+.035*ramp(t,1,149),.008)
    cmd=proof()["command"]
    with c.place(960,570+54*(1-a),alpha=a):
        c.glass(0,0,1866,602,r=51,thickness=15,dye=.46,frost=23,shadow=49)
        with c.place(-917,-286.5):
            c.layer(asset(c,test_panel),917,286.5,1834,573,r=35)
            v=ramp(t,2,43)
            count=round(v*len(cmd))
            w=c.text(104,151,cmd[:count],43,BLACK,562,"l","mono",track=0)
            c.box(112+w,153,3,48,BLUE,a=1-ramp(t,44,48))
            c.box(914,261,1750,158,"#fafdff",a=1-ramp(t,47,58))
            c.box(914,470,1750,94,"#fafdff",a=1-ramp(t,62,72))
            c.box(917,470,1777,88,TEAL,r=9,a=.09*ramp(t,67,81))
        c.pointer(*arc(t,16,90,(907,227),(426,238),48),2.64,"check",a=window(t,23,48,128,153))
        c.text(-877,-421,"shell",46,BLUE,620,"l","mono")
        c.text(869,-424,c.L("回归测试通过。","Regression test passed."),61,BLACK,648,"r",a=ramp(t,65,87))


def coding(c,t):
    # A short pan over the exact implementation, followed by a match
    # cut to the existing assertion being entered at its real line number.
    if c.index>=REEL["coding"]+511:
        test(c,t-511)
        return
    if c.index>=REEL["coding"]+333:
        probe(c,t-333)
        return
    c.start(still=.54,soft=4)
    inspect=c.index<REEL["coding"]+119
    if inspect:
        x,y,z,yaw,pitch,roll=key(t,(0,872,633,1.927,-.091,.07,-.056),
                            (58,976,607,1.447,-.132,-.07,.04),
                            (119,1037,562,.842,.053,.024,-.02))
    else:
        x,y,z,yaw,pitch,roll=key(t,(119,1037,562,.842,.053,.024,-.02),
                            (171,1028,558,1.104,-.08,.057,.014),
                            (251,1079,613,1.227,-.068,.049,.031),
                            (310,1028,644,1.511,.013,.027,-.023),
                            (336,991,671,1.76,.045,.007,-.037))
    c.camera(x,y,z,yaw,pitch,roll,.016)
    rust(c,t)
    c.camera()
    # The tool name is a lower third on the film. It never appears as a
    # menu or toolbar in the original application's native window.
    for a,b,k,line in [(0,119,"read",c.L("找到光标的落点","Locate the pointer tip")),
                       (119,333,"edit",c.L("补上回归测试","Add a regression test"))]:
        v=window(t,a,a+17,b-18,b)
        if v<=0:continue
        with c.place(960,933+45*(1-v),alpha=v):
            c.glass(0,0,813,123,r=61.5,thickness=13,dye=.83,frost=36,shadow=41)
            c.text(-335,0,k,45,BLUE,613,"l","mono")
            c.line(-172,-24,-172,24,"#9fb5d8",1.6)
            c.text(91,0,line,42,BLACK,641,maxw=456)


def development(c):
    t=c.n
    if c.index<EDITOR["build"][0]:
        stage(c,t-REEL["stage"])
    elif c.index<REEL["source"]:
        type_take(c,"build")
    elif c.index<REEL["coding"]:
        c.start()
        c.layer(c.negative_frame("code",c.index-REEL["source"]),960,540,1920,1080)
    elif c.index<REEL["brand"]:
        coding(c,t-REEL["coding"])
    elif c.index<REEL["connect"]:
        dev_heading(c,t-REEL["brand"])
    elif c.index<REEL["github"]:
        from release_scene import connect
        connect(c,t-REEL["connect"])
    else:
        from release_scene import github
        github(c,t-REEL["github"])
