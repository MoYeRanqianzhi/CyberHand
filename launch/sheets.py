"""The event workbook, editable presentation and artwork for the relay.

A single series supplies the totals, differences, chart knots, slide and
monitor thumbnails. The tube is shaded along the measured curve. A segment
never overshoots the event's cumulative numbers on a flat hour.
"""
from functools import lru_cache
import math

import cv2
import numpy as np
from PIL import Image, ImageDraw
from scipy.interpolate import PchipInterpolator

from continuity import choose, ROOT
from paint import (Page, BLUE, SUB, MUTED, TEAL, BLACK, MILK, COLD, RED, HAIR,
                   GOLD, PURPLE, photo, gradient, rgb)
from arrival import SIGNUPS, dial, window_controls

TOTAL=f"{SIGNUPS[-1]:,}"
SHEET=(1256,974)
DECK=(1632,1012)
GRAPH=(740,380)
SCREEN=(1104,621)
CENTER=(781,518)
# Source range in workbook coordinates, also used by selection handles.
AX,BX,TOP,STEP=69,610,214,49
KNOTS_X=np.linspace(62,689,len(SIGNUPS))
KNOTS_Y=326-298*np.array(SIGNUPS)/2600


def spreadsheet(lang):
    L=lambda z,e:choose(lang,z,e)
    p=Page(*SHEET,"#ffffff",3)
    p.box(0,0,1256,144,"#f7fafa")
    p.box(0,0,1256,50,"#e2f1ed")
    p.icon("table",31,25,25,TEAL)
    p.text(59,25,L("发布会报名人数.xlsx","Launch signups.xlsx"),20,BLACK,600)
    p.icon("star",298,25,18,SUB)
    p.icon("clock",338,25,18,SUB)
    window_controls(p,1133,24)
    for j,name in enumerate(L(["文件","开始","插入","布局","公式","数据","审阅","视图"],
                              ["File","Home","Insert","Layout","Formulas","Data","Review","View"])):
        x=45+j*102
        p.text(x,73,name,19,TEAL if j==2 else BLACK,620 if j==2 else 480,"m")
        if j==2:p.box(x-29,93,58,3,TEAL,1)
    p.line(0,96,1256,96)
    groups=[("grid","数据透视表","Pivot table"),("table","表格","Table"),
            ("picture","图片","Picture"),("chart","图表","Chart"),
            ("sliders","筛选","Filter"),("text","文本","Text"),("more","","")]
    for i,(icon,z,e) in enumerate(groups):
        x=30+i*159
        if i==3:p.box(x-12,101,142,37,"#daeee7",5)
        p.icon(icon,x+9,119,23,TEAL if i in [0,1,3] else SUB)
        p.text(x+30,119,L(z,e),18,TEAL if i==3 else BLACK,540)
        if i!=6:p.icon("expand",x+115,119,15,SUB)
    p.line(0,143,1256,143)
    p.box(12,149,118,27,"#fbfcff",4,HAIR)
    p.text(26,162,"A1",16,BLACK,500,face="mono")
    p.icon("expand",112,162,13,SUB)
    p.icon("x",158,162,17,SUB)
    p.icon("check",192,162,17,TEAL)
    p.text(228,162,"fx",19,SUB,590,face="mono")
    p.box(259,149,985,27,"#ffffff",4,HAIR)
    p.text(278,162,L("时间","Time"),16,BLACK)
    p.box(0,181,1256,33,"#f1f4f6")
    p.box(0,181,AX,716,"#f1f4f6")
    xs=[AX,245,421,BX,795,985,1159,1330]
    for i,x in enumerate(xs[:-1]):
        p.line(x,181,x,897,"#d8e1ea")
        p.text((x+xs[i+1])*.5,197,chr(65+i),16,SUB,640,"m")
    p.box(AX,TOP,BX-AX,STEP,"#ecf6f2")
    names=L(["时间","新增报名","累计报名"],["Time","New","Total"])
    for j in range(14):
        y=TOP+STEP*j
        p.line(0,y,1256,y,"#dfe5ed")
        p.text(33,y+24,str(j+1),16,MUTED,550,"m")
        if j==0:
            for k,s in enumerate(names):
                p.text(xs[k]+19,y+24,s,22,TEAL,655)
                p.icon("expand",xs[k+1]-21,y+24,14,TEAL)
        elif j<=len(SIGNUPS):
            n=SIGNUPS[j-1]
            previous=SIGNUPS[j-2] if j>1 else 0
            for k,s in enumerate([f"{j+5:02}:00",f"{n-previous:,}",f"{n:,}"]):
                p.text(xs[k+1]-21,y+24,s,24,BLACK,580 if k==2 else 480,"r")
    p.box(0,898,1256,44,"#f0f4f7")
    p.icon("left",28,920,18,SUB)
    p.icon("right",60,920,18,SUB)
    p.icon("hamburger",103,920,17,SUB)
    p.box(138,898,155,43,"#fff")
    p.text(215,919,L("报名统计","Signups"),17,TEAL,610,"m")
    p.line(144,940,287,940,TEAL,3)
    p.icon("plus",325,921,19,SUB)
    p.box(0,942,1256,32,"#e8f0ef")
    p.text(22,959,L("就绪","Ready"),15,SUB)
    p.icon("grid",982,958,18,TEAL)
    p.icon("minus",1029,958,15,SUB)
    p.line(1047,958,1162,958,MUTED)
    p.dot(1095,958,5,TEAL)
    p.icon("plus",1176,958,16,SUB)
    p.text(1233,958,"100%",14,SUB,500,"r")
    return p


def plot_paper(lang):
    p=Page(*GRAPH,"#fbfdff",4)
    for i in range(6):
        y=326-298*i*500/2600
        p.line(61,y,693,y,"#d3e0f0",.9)
        p.text(49,y,f"{500*i:,}",13,SUB,530,"r")
    for i,x in enumerate(KNOTS_X):
        p.text(x,350,f"{6+i:02}:00",13.2,SUB,510,"m")
    return p


@lru_cache(2)
def tube(d=4):
    """Shade a bevel normal at every sample of a monotone swept spline.

    Use the local curve slope to obtain the true normal distance. Four
    different colours of light meet at the top of the tube. A translucent
    wash under the chart keeps its depth visible over both kinds of paper.
    """
    w,h=GRAPH
    spline=PchipInterpolator(KNOTS_X,KNOTS_Y)
    x=np.arange(w*d,dtype=np.float32)/d+.5/d
    y=np.arange(h*d,dtype=np.float32)[:,None]/d+.5/d
    xx=np.clip(x,KNOTS_X[0],KNOTS_X[-1])
    yy=spline(xx).astype(np.float32)
    slope=spline.derivative()(xx).astype(np.float32)
    slope=np.where(x!=xx,0.,slope)
    norm=np.sqrt(1.+slope*slope)
    v=(y-yy)/norm
    dist=np.hypot(x-xx,v)
    # The laminar coloured body under the line is deliberately pale.
    # Alpha is very small outside the plot, so marks on other slides survive.
    def sat(a):return np.clip(a,0,1)
    def bell(a):return np.exp(-a*a)
    base=np.array([rgb(c) for c in ["#00a19e","#0a97cd","#015af4","#3f37de","#ac43e2"]])
    color=np.stack([np.interp(x,[62,192,372,555,689],a) for a in base.T],axis=-1).astype(np.float32)
    img=np.zeros((h*d,w*d,4),dtype=np.uint8)
    wash=sat((y-yy)*d)*sat((326-y)*d)*(xx==x)*(.03+.24*np.exp(-np.maximum(0.,y-yy)/101.))
    a=sat(.5+d*(6.75-dist))
    shadow=.23*bell((v-8)/8.1)*sat(6-np.abs(x-xx))
    light=(.67*bell((v+4.8)/.68)+.35*bell((v-3.5)/1.1)+.36*bell((v+1.7)/2.6))
    rim=.8+.16*np.cos(v*.54)+.14*slope
    alpha=a+np.maximum(wash,shadow)*(1-a)
    for i in range(3):
        tube_ink=color[:,i]*rim+light*[185,245,250][i]
        body=color[:,i]*.9+25.
        img[:,:,i]=np.uint8(np.clip(body*(1-a)+a*tube_ink,0,255))
    img[:,:,3]=np.uint8(np.round(255*alpha))
    return Image.fromarray(img)


def plot_line(lang):
    return tube()


def slide_back(lang,which):
    L=lambda z,e:choose(lang,z,e)
    p=Page(*SCREEN,"#edf4ff",3)
    if which in [0,3]:
        p.fit(photo(337 if which==0 else 62),0,0,*SCREEN)
        if which==3:
            p.im=p.im.transpose(Image.Transpose.FLIP_LEFT_RIGHT)
            p.draw=ImageDraw.Draw(p.im)
        dial(p,65,68,.76)
        p.text(98,68,L("周五直播","Friday Live"),21,BLUE,660)
        p.text(52,261,"CyberHand",75,BLACK,695,face="brand",track=-3.2)
        p.text(55,348,L("新品发布会","Product launch") if which==0 else L("现场问答","Q&A"),65,BLUE,650,track=-2.3)
        p.text(57,541,L("周五晚    /    20:00","Friday   /   8 PM"),26,BLACK,580)
    elif which==1:
        p.im=gradient(*p.im.size,[(0.,"#1d449d"),(.54,"#234fc0"),(1.,"#563cc5")])
        p.draw=ImageDraw.Draw(p.im)
        p.text(61,80,L("今晚的安排","Tonight"),49,"white",680)
        for i,title in enumerate(L(["开场影片","产品演示","现场问答"],["Opening film","Live demo","Audience Q&A"])):
            y=221+i*139
            p.line(62,y-67,1042,y-67,"#90aee8")
            p.text(64,y,f"0{i+1}",27,"#b2e4ff",585)
            p.text(199,y,title,49,"#fff",570)
            p.text(1033,y,L(["20:00","20:05","20:25"],["8:00 PM","8:05 PM","8:25 PM"])[i],39,"#fff",520,"r")
    else:
        p.im=gradient(*p.im.size,[(0,"#d3eff5"),(.32,"#e4f0ff"),(.84,"#e2eafe"),(1,"#e9e4ff")])
        p.draw=ImageDraw.Draw(p.im)
        dial(p,66,62,.73)
        p.text(98,62,L("周五直播","Friday Live"),20,BLUE,610)
        p.text(1049,62,"03    /    04",19,BLUE,580,"r")
        p.text(54,227,L("报名人数","Signups"),40,BLACK,630)
        p.text(49,324,TOTAL,96,BLUE,660,track=-4)
        p.text(55,411,L("截至今天 17:00","As of 5 PM today"),25,SUB,550)
        p.text(56,554,"CyberHand",25,BLACK,680,face="brand",track=-.8)
        p.box(357,133,694,369,"#fafdff",22,"#fff",3)
    return p


def slide_print(lang):
    p=slide_back(lang,2)
    p.fit(plot_paper(lang),367,145,674,346)
    p.fit(tube(),367,145,674,346)
    for i,(x,y) in enumerate(zip(KNOTS_X,KNOTS_Y)):
        p.dot(367+x*.911,145+y*.911,6.5,"white",BLUE,2.1)
    return p


def slide_ui(lang):
    L=lambda z,e:choose(lang,z,e)
    p=Page(*DECK,"#e9ebef",2)
    p.box(0,0,1632,51,"#f9eee9")
    p.icon("slides",27,25,24,"#ce4b21")
    p.text(53,25,L("发布会演示稿.pptx","Friday Live.pptx"),18,BLACK,600)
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
        p.fit(slide_back(lang,j),32,y,157,88,2)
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
