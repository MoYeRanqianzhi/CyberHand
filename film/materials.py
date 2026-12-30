"""Original launch collateral, film props and legible UI plates.

These are designed scenes. Browser pages used in the check shot are
actual captures and are never fabricated by this module. Use the same
full-resolution finished artwork for the invitation and edit monitor.
"""
from functools import lru_cache
import colorsys
import math

import numpy as np
from PIL import Image, ImageDraw, ImageOps

from lettering import Art
from reels import boat, CACHE, BEAT

INK = "#122d37"
RED = "#f05234"
MUTED = "#657886"
BLUE = "#3381ff"
MINT = "#1bdfaa"
PINK = "#fc6da2"
GOLD = "#ffc347"
PURPLE = "#a381ff"
PALETTE = [BLUE, MINT, RED, PINK, GOLD, PURPLE, "#30d6ff", "#fe843f"]


@lru_cache(1)
def sail():
    return Image.fromarray(boat())


@lru_cache(3)
def identity(w, h):
    """A companion poster built from the campaign palette and contour
    lines. Keep the boat itself for the edit reveal instead of repeating
    the whole painting in every application before we reach the cut.
    """
    k = 2
    art = Image.new("RGB", (w*k,h*k), "#13373c")
    draw = ImageDraw.Draw(art)
    r = w*.15
    draw.ellipse(((w*.62-r)*k,(h*.33-r)*k,(w*.62+r)*k,(h*.33+r)*k), fill="#ff6342")
    x = np.linspace(-.01,1.01,241)
    for i in range(124):
        f = i/123
        y = .54+.69*f+.08*np.cos(x*7-2*f)+.085*np.sin(x*4.6+5*f)
        y += .078*np.sin(x*4.7-1.5*f)-.07*np.cos(5.4*x+3*f)
        y += .016*np.sin(26*x+5*f)+.006*np.sin(58*x+f)
        points = list(zip(x*w*k,y*h*k))
        if i==0:
            draw.polygon(points+[(w*k,h*k),(0,h*k)], fill="#0d2b31")
        gain = .4+.6*(.5+.5*math.cos(8*f+.5))
        col = tuple(int(c*gain) for c in (142,229,210))
        draw.line(points, fill=col, width=max(1,int(.0025*w*k)))
    return art


def invite():
    """The old time is intentionally large enough for a 6-inch screen."""
    a = Art(1540, 820, "#fffcf4")
    photo = identity(768, 820)
    a.paste(photo, 772, 0, 768, 820)
    a.dot(103, 91, 15, RED)
    a.text(138, 90, "CyberHand", 36, INK, 760, "brand", track=-1)
    a.text(659, 92, "邀请函", 28, MUTED, 500, align="rm")
    a.rule(86, 162, 672, 162, "#d4d8d5", 2)
    a.text(79, 282, "周五发布会", 91, INK, 680, track=-2)
    a.text(85, 385, "线上直播", 35, MUTED, 460, track=3)
    a.text(66, 557, "19:00", 197, INK, 610, "en", track=-10)
    a.rule(86, 706, 672, 706, "#d4d8d5", 2)
    a.text(86, 753, "FRIDAY     /     LIVE", 24, INK, 560, track=2)
    a.text(667, 751, "草稿", 24, RED, 530, align="rm")
    return a


def briefing():
    """The actual request stays in the Harness editor, not a title card."""
    a = Art(1320, 426, "#f7fafc")
    a.box(2, 2, 1315, 421, None, 44, "white", 3)
    a.text(100, 63, "CyberHand", 38, INK, 720, "brand", track=-1.2)
    a.text(1228, 62, "Alt + X", 25, MUTED, 560, "en", "rm")
    a.rule(40, 107, 1280, 107, "#e1e8ed", 2)
    a.paste(ImageOps.fit(sail(), (146, 90), centering=(.61, .5)), 52, 344, 73, 45, 8)
    a.text(144, 366, "主视觉.png", 25, INK, 520)
    for n, (x, title, glyph) in enumerate(((342, "会议录音.wav", "WAV"), (650, "参考片.mp4", "MP4"))):
        a.box(x, 345, 68, 42, "#dfe9f2", 10)
        a.text(x+34, 366, glyph, 18, "#37536b", 690, "en", "mm")
        a.text(x+84, 366, title, 25, INK, 520)
    a.dot(1245, 361, 37, "#102e43")
    for x, y in [(1245, 377), (1232, 359), (1258, 359)]:
        a.rule(x, y, 1245, 346, "white", 4.5)
    return a


def launch_item(index, updated):
    """Three independent layouts with their own editable launch times."""
    t = "20:00" if updated else "19:00"
    a = Art(840, 600, "#fbfcfd")
    edge, low = "#dce3e9", "#eef2f5"
    nav = ("演示稿", "邀请函", "报名页")[index]
    for k, c in enumerate(["#ff7262", "#ffbe46", "#42cd83"]):
        a.dot(31+k*21, 33, 6, c)
    a.text(420, 33, nav, 26, INK, 560, align="mm")
    a.rule(0, 66, 840, 66, edge, 2)
    if index == 0:
        a.box(0, 67, 840, 534, "#e7ecf1")
        a.box(0, 68, 140, 534, "#f8fafc")
        for n in range(5):
            a.box(12, 92+93*n, 116, 66, ("#dbe4dc", "#172e38", "#f4cf9c")[n%3], 6)
            if n == 0:
                a.paste(sail(), 12, 92, 116, 66, 5)
                a.box(8, 88, 124, 74, None, 7, BLUE, 3)
            else:
                a.box(24, 111+93*n, 25, 27, RED, 4)
                for r in range(3):
                    a.box(59, 112+93*n+10*r, 49-6*r, 4, "#799597", 2)
        a.box(171, 118, 638, 404, "#102e35", 4)
        a.paste(ImageOps.fit(sail(), (650, 808), centering=(.78,.5)), 484,118,325,404)
        a.dot(210, 160, 8, RED)
        a.text(230, 160, "CyberHand", 21, "#fbfdf7", 650, "brand")
        a.text(193, 267, "周五发布会", 51, "#fbfdf7", 620)
        a.text(196, 329, "线上直播", 23, "#b2d1d2", 430)
        a.text(188, 420, t, 89, "#fbfdf7", 560, "en", track=-4)
        a.text(175, 560, "01   /   12", 17, MUTED, 580)
    elif index == 1:
        a.text(37, 107, "主题", 22, MUTED)
        a.text(118, 107, "周五发布会邀请函", 25, INK, 600)
        a.rule(25, 142, 815, 142, edge, 1)
        a.box(38, 169, 764, 330, "#fbf5e9", 13)
        a.paste(identity(347,330), 455,169,347,330)
        a.text(71, 232, "诚邀你参加", 30, INK, 520)
        a.text(69, 309, "周五发布会", 57, INK, 670)
        a.text(66, 413, t, 85, INK, 560, "en", track=-4)
        a.box(645, 522, 155, 53, BLUE, 26)
        a.text(722, 547, "存为草稿", 22, "white", 550, align="mm")
    else:
        a.box(0, 68, 840, 532, low)
        a.box(38, 103, 439, 452, "#ffffff", 19)
        a.text(68, 157, "活动设置", 35, INK, 620)
        for k, label in enumerate(["活动名称", "开场时间"]):
            a.text(70, 221+k*129, label, 24, MUTED)
            a.box(65, 252+k*128, 381, 80, "#f7fafc", 11, edge, 2)
        a.text(86, 291, "周五发布会", 32, INK, 550)
        a.text(82, 418, t, 53, INK, 610, "en", track=-2)
        a.dot(407, 418, 16, None, MUTED, 2)
        a.rule(407, 406, 407, 418, MUTED, 2)
        a.rule(407, 418, 417, 421, MUTED, 2)
        a.box(312, 486, 136, 48, "#176d63", 24)
        a.text(380, 510, "保存", 22, "white", 580, align="mm")
        a.box(512, 102, 282, 454, "#fdfaf0", 29, "#183438", 8)
        a.paste(identity(240,246), 533,127,240,246,10)
        a.text(537, 411, "周五发布会", 30, INK, 660)
        a.text(537, 457, "线上直播", 19, MUTED, 520)
        a.box(535, 489, 232, 39, "#144342", 18)
        a.text(651, 507, "预约直播", 18, "white", 510, align="mm")
    return a


def editor():
    """The empty centre becomes the actual moving program monitor.
    Scopes, bin and ruler are static. Clips, meters and heads are layers
    so a pointer can cut the lead-in without changing the source still.
    """
    a = Art(1920,1080,"#0c1016")
    pale, muted, rule = "#f5f9ff", "#9eaac1", "#303540"
    a.box(0,0,1920,68,"#191d24")
    a.text(34,34,"序影",29,pale,650)
    a.text(960,34,"周五发布会   /   开场片",27,pale,550,align="mm")
    a.box(1773,12,120,44,"#3778fc",10)
    a.text(1833,33,"导出",22,"white",560,align="mm")
    a.box(17,82,387,533,"#181d26",13)
    a.text(39,115,"项目素材",24,pale,580)
    a.text(369,115,"＋",24,muted,550,align="rm")
    a.paste(sail(),38,151,341,192,9)
    a.text(40,372,"主视觉.png",22,pale)
    for n, (label, kind, color) in enumerate((("片头字幕","T",PURPLE),
            ("开场音乐.wav","S",MINT), ("参考片.mp4","V",BLUE))):
        y=430+68*n
        a.rule(37,y-32,379,y-32,rule)
        a.box(38,y-18,37,37,color,8)
        a.text(56,y,kind,19,"#0e1630",710,align="mm")
        a.text(91,y,label,21,pale)
    # The preview rectangle spans (514, 88) through (1410, 592).
    a.text(467,607,"100%",16,muted,550)
    a.text(962,610,"PROGRAM",16,muted,570,align="mm",track=2)
    a.box(1517,82,386,533,"#181d26",13)
    a.text(1543,115,"调色",24,pale,590)
    rng=np.random.default_rng(44)
    for layer, col in enumerate(("#db6e84","#5ed8ae","#85b8ff")):
        for i in range(158):
            x=1551+i*2
            q=i/158
            h=(.22+.24*math.sin(22*q+layer)+1.*math.exp(-((q-.46-.12*layer)/.19)**2))
            a.rule(x,255,x,255-(.51+.36*rng.random())*h*83,col,1)
    for n, label in enumerate(("曝光","饱和度","对比度")):
        y=296+n*46
        a.text(1550,y,label,20,muted)
        a.box(1642,y-2,222,4,rule,2)
        a.box(1642,y-2,126+26*n,4,"#9bb0ce",2)
        a.dot(1768+26*n,y,7,pale)
    for n, label in enumerate(("阴影","中间调","高光")):
        x=1598+111*n
        for k in range(180):
            hue=tuple(round(c*255) for c in colorsys.hsv_to_rgb(k/180,.69,.94))
            angle=math.pi*k/90
            a.rule(x+36*math.cos(angle),490+36*math.sin(angle),
                   x+44*math.cos(angle),490+44*math.sin(angle),hue,2)
        a.dot(x-6+n*7,491-4*n,5,pale)
        a.text(x,566,label,19,muted,align="mm")
    a.box(0,632,1920,448,"#161b23")
    a.box(0,632,1920,56,"#232a35")
    a.text(38,661,"时间线",24,pale,580)
    for n in range(101):
        x=236+n*16
        a.rule(x,688,x,677 if n%5 else 668,muted,1)
        if n%10==0:
            a.text(x,651,f"00:{n//10:02}",16,muted,520,"code","mm")
    for n,(track, title, c) in enumerate((("T1","字幕",PURPLE),("V1","画面",BLUE),
                                           ("A1","音乐",MINT),("A2","音效",PINK))):
        y=(740,833,929,1016)[n]
        a.text(39,y,track,21,c,690,"code")
        a.text(92,y,title,22,pale)
        a.rule(27,(779,889,973,1058)[n],1888,(779,889,973,1058)[n],rule)
    a.rule(210,689,210,1070,rule,2)
    return a


def waveform():
    # If the score exists, populate the lane from its actual samples.
    # A generated ruler is sufficient for the initial layout review.
    a=Art(1400,65,"#154646")
    samples=CACHE/"score.wav"
    if samples.exists():
        import soundfile as sf
        audio, sr=sf.read(samples,start=15*48000,frames=8*48000,dtype="float32")
        if sr!=48000:
            raise ValueError("The score clock changed")
        data=np.abs(audio.mean(axis=1))
        values=np.array([np.quantile(p,.96) for p in np.array_split(data,700)])
        values=values/max(np.max(values),.01)
    else:
        x=np.arange(700)
        values=(.24+.62*np.exp(-np.mod(x,80*BEAT)*.11))*np.random.default_rng(7).uniform(.5,1,700)
    for i, v in enumerate(values):
        a.rule(2*i,32-v*30,2*i,32+v*30,"#43e2bb",1.55)
    return a


def strip():
    a=Art(1440,94,"#23558a")
    for j in range(9):
        a.paste(sail(),j*160+2,5,156,84,3)
    return a
