"""Bilingual film props for the launch job.

Use the existing sheet designer, cumulative series and PowerPoint-style
workspace from the original rehearsal. Replace every old project image
and every scheduling cue. The same four masters feed the large display,
the slide navigator, the operator fan and the finished show prints.
"""
from functools import lru_cache
import json
import zipfile
from io import BytesIO
import csv
import io
from pathlib import Path

import numpy as np
from PIL import Image
import soundfile as sf
from timeline import CACHE,HERE,ROOT,OUT,choose,read
from paint import (Page,BLACK,BLUE,SUB,TEAL,MUTED,HAIR,PURPLE,RED,
                   gradient,ImageDraw)
from arrival import window_controls
from sheets import (SIGNUPS,SCREEN,DECK,TOTAL,plot_paper,tube,KNOTS_X,KNOTS_Y)

BRIEF=read(HERE/"launch-kit.json")
assert BRIEF["signups"]==SIGNUPS
PROJECT=CACHE/"event"
DIR=CACHE/"iris"


def take(i,proof=False):
    f=DIR/"master"/f"{i:03}.png"
    if not f.exists() and proof:
        return min((DIR/"tests3").glob("???.png"),key=lambda f:abs(int(f.stem)-i))
    return f


@lru_cache(6)
def still(i):
    # Proof-only lookups are permitted when doing the layout. Full runs
    # check all 150 negatives *before* this module can be photographed.
    with Image.open(take(i,True)) as image:return image.convert("RGB")


@lru_cache(2)
def recording(lang):
    wav=CACHE/"guides"/(lang+".wav")
    data,rate=sf.read(wav,dtype="float32")
    assert data.ndim==1 and rate==22050
    peaks=np.array([abs(block).max() for block in np.array_split(data,158)])
    return len(data)/rate,(peaks/max(peaks))**.658


def envelope(lang,dim=False):
    duration,peaks=recording(lang)
    p=Page(860,298,d=4)
    for i,s in enumerate(peaks):
        x=(i+.5)*860/len(peaks)
        h=max(2,141*s)
        p.box(x-1.74,149-h,3.5,2*h,"#b0c8e3" if dim else BLUE,1.73)
    return p


def titles(lang):
    # Art is mapped to the physical 16:9 LED wall, with the lettering
    # composited at the final surface density after the camera moves.
    L=lambda a,b:choose(lang,a,b)
    p=Page(1920,1080,d=2)
    p.text(129,473,"CyberHand",124,BLACK,691,"l","brand",track=-6.4)
    p.text(134,617,L("新品发布会","Product launch"),94,BLUE,623,"l",track=-2.83)
    return p


def cover(lang,frame=149):
    p=Page(1920,1080,"#f5f9ff",2)
    p.fit(still(frame),0,0,1920,1080)
    p.fit(titles(lang),0,0,1920,1080)
    return p


def art(lang,which,filled=True):
    L=lambda a,b:choose(lang,a,b)
    p=Page(*SCREEN,"#edf4ff",3)
    if which==0:
        p.fit(cover(lang),0,0,*SCREEN)
    elif which==1:
        p.fit(still(30),0,0,*SCREEN)
        # A translucent fill in ImageDraw on this RGB target replaces the
        # pixels. Blend the tint over the actual iris before drawing
        # the play control, so every small slide keeps the film visible.
        p.im=Image.blend(p.im,Image.new("RGB",p.im.size,"#1d3688"),106/255)
        p.draw=ImageDraw.Draw(p.im)
        p.text(58,73,L("开场片","Opening film"),31,"white",656,"l")
        p.dot(552,310,67,"#f8fdff")
        p.icon("play",558,310,57,BLUE)
        p.text(58,555,"3840 × 2160     /     60 fps",26,"white",570,"l","mono")
    elif which==2:
        p.im=gradient(*p.im.size,[(0,"#d3eff5"),(.32,"#e4f0ff"),(.84,"#e2eafe"),(1,"#e9e4ff")])
        p.draw=ImageDraw.Draw(p.im)
        p.text(59,62,"CyberHand",25,BLACK,683,"l","brand",track=-1.1)
        p.text(1049,62,"03    /    04",19,BLUE,580,"r")
        p.text(54,227,L("报名人数","Signups"),40,BLACK,630)
        p.text(49,324,TOTAL,96,BLUE,660,track=-4)
        p.text(55,411,L("截至 17:00","As of 5 PM"),25,SUB,550)
        p.text(56,554,L("新品发布会","Product launch"),25,BLACK,630)
        p.box(357,133,694,369,"#fafdff",22,"#fff",3)
        if filled:
            p.fit(plot_paper(lang),367,145,674,346)
            p.fit(tube(),367,145,674,346)
            for i,(x,y) in enumerate(zip(KNOTS_X,KNOTS_Y)):
                p.dot(367+x*.911,145+y*.911,6.5,"white",BLUE,2.1)
    elif which==3:
        p.fit(still(99),0,0,*SCREEN)
        p.text(58,70,"CyberHand",29,BLACK,684,"l","brand",track=-1.15)
        p.text(55,275,L("现场提问","Questions"),74,BLACK,665,track=-3)
        p.text(56,381,L("欢迎举手。","Raise a hand."),49,BLUE,604,track=-1.4)
    return p


def sample_skill(lang):
    info=BRIEF[lang]
    rows=["---","name: launch","description: "+info["description"],"---",
          "",choose(lang,"# 交付要求","# Delivery"),""]
    return "\n".join([*rows,*["- "+s for s in info["instructions"]]])+"\n"


def guide(lang):
    p=Page(894,638,"#fff",3)
    rows=sample_skill(lang).splitlines()
    p.box(0,0,894,93,"#edf4ff")
    p.icon("file",50,46,33,BLUE)
    p.text(91,46,"launch / SKILL.md",29,BLACK,631,face="mono")
    p.icon("more",828,46,28,SUB)
    p.line(0,93,894,93)
    for i,s in enumerate(rows[:4]):
        p.text(52,138+i*43,s,26,BLUE if i in [1,2] else MUTED,503,
               face="zh" if i==2 and lang=="zh" else "mono",maxw=798)
    p.text(53,344,rows[5][2:],40,BLACK,676)
    for j,line in enumerate(rows[7:]):
        p.dot(69,418+j*72,5,BLUE)
        p.text(96,418+j*72,line[2:],33,BLACK,552,maxw=742)
    return p


def script(lang):
    L=lambda a,b:choose(lang,a,b)
    p=Page(920,615,"#fff",2)
    p.box(0,0,920,81,"#e7f7f6")
    p.icon("wave",51,40,33,TEAL)
    p.text(92,40,L("提词器   /   主舞台","Prompter   /   Main stage"),29,BLACK,655)
    p.icon("play",848,40,26,TEAL)
    for j,line in enumerate(L(["欢迎来到 CyberHand 新品发布会。","开场影片，准备。","灯光切换至舞台中央。",
                  f"今天，{TOTAL} 人报名参加。","接下来，现场演示。","有问题，请随时举手。"],
                 ["Welcome to the CyberHand launch.","Roll the opening film.","Lights to center stage.",
                  f"{TOTAL} people signed up today.","Let’s see it in action.","Questions? Raise a hand."])):
        p.text(37,137+82*j,f"0{j+1}",24,TEAL,601,"l","mono")
        p.text(108,137+82*j,line,40,BLACK,567,maxw=765)
    return p


def lightplot(lang):
    p=Page(920,615,"#132641",2)
    p.icon("sliders",49,45,35,"#8cffe5")
    p.text(96,46,choose(lang,"舞台   /   灯光","Stage   /   Lighting"),29,"#fff",626)
    p.icon("more",848,46,26,"#a0d8f9")
    for i in range(9):
        x=69+98*i
        col=["#4cc2fc","#68edd4","#ffa679","#b0a1fc"][i%4]
        p.box(x-37,97,74,471,"#1b365b",13)
        p.dot(x,153,23,col)
        for k in range(10):p.line(x-28,224+k*26,x+28,224+k*26,"#405a79",1.3)
        p.box(x-3,202,6,293,"#10213e",2)
        p.text(x,534,f"0{i+1}",24,"#dcf7ff",636,"m","mono")
    return p


def complete(lang):
    p=canvas(lang)
    p.fit(art(lang,2),229,207.5,1104,621)
    p.fit(art(lang,2),32,458,157,88)
    return p


def canvas(lang):
    L=lambda z,e:choose(lang,z,e)
    p=Page(*DECK,"#e9ebef",2)
    p.box(0,0,1632,51,"#f9eee9")
    p.icon("slides",27,25,24,"#ce4b21")
    p.text(53,25,L("发布会演示稿.pptx","Launch deck.pptx"),18,BLACK,600)
    window_controls(p,1512,25)
    p.box(0,51,1632,114,"#ffffff")
    for j,s in enumerate(L(["文件","开始","插入","绘图","设计","切换","动画","放映","视图"],
                           ["File","Home","Insert","Draw","Design","Transitions","Animations","Slide show","View"])):
        p.text(22+106*j,75,s,18,BLACK,560)
    p.line(228,95,286,95,"#c4481a",3)
    p.line(0,96,1632,96)
    p.box(1458,59,139,35,"#b1441d",6)
    p.icon("play",1481,76,17,"white")
    p.text(1501,76,L("放映","Present"),18,"white",620)
    for j,(ico,s) in enumerate(zip(["slides","table","picture","grid","chart","text","movie","wave"],
        L(["新建幻灯片","表格","图片","形状","图表","文本框","视频","音频"],
          ["New slide","Table","Pictures","Shapes","Chart","Text box","Video","Audio"]))):
        x=32+j*166
        p.icon(ico,x,131,25,[BLUE,TEAL,BLUE,BLUE,PURPLE,SUB,RED,TEAL][j])
        p.text(x+24,131,s,17)
        p.icon("expand",x+123,131,14,SUB)
    p.box(0,165,208,808,"#f6f6f8")
    p.line(208,165,208,973)
    for j in range(4):
        y=206+j*126
        p.text(12,y+10,str(j+1),16,SUB,580)
        if j==2:p.box(28,y-4,165,96,None,5,"#ba421e",3)
        p.fit(art(lang,j,False),32,y,157,88,2)
    p.box(1358,165,274,805,"#fcfcfd")
    p.line(1358,165,1358,970)
    p.text(1379,202,L("设置背景格式","Format Background"),20,BLACK,630)
    p.icon("x",1605,202,18,SUB)
    p.line(1372,233,1614,233)
    for j,icon in enumerate(["picture","sliders","grid"]):
        p.icon(icon,1398+j*58,272,26,BLUE if not j else SUB)
    p.icon("expand",1389,340,16,SUB)
    p.text(1411,340,L("填充","Fill"),19,BLACK,620)
    for j,s in enumerate(L(["纯色填充","渐变填充","图片或纹理填充","图案填充"],
                             ["Solid fill","Gradient fill","Picture or texture","Pattern fill"])):
        y=395+j*46
        p.dot(1395,y,8,None,BLUE if j==1 else MUTED,1.4)
        if j==1:p.dot(1395,y,4,BLUE)
        p.text(1417,y,s,17,SUB)
    for j,s in enumerate(L(["方向","透明度","亮度"],["Direction","Transparency","Brightness"])):
        y=605+j*58
        p.text(1380,y,s,17,BLACK)
        p.box(1522,y-16,88,32,"#fff",4,HAIR)
        p.text(1533,y,["90°","0%","0%"][j],16)
        p.icon("expand",1592,y,15,SUB)
    p.line(227,869,1324,869,"#c5cad3")
    p.text(236,903,L("单击此处添加备注","Click to add notes"),18,MUTED)
    p.box(0,969,1632,43,"#f5f5f6")
    p.text(18,990,L("第 3 张，共 4 张","Slide 3 of 4"),16,SUB)
    for i,icon in enumerate(["slides","grid","play","minus","plus"]):
        p.icon(icon,1288+i*48,990,19,SUB)
    p.text(1600,990,"100%",15,SUB,500,"r")
    return p
