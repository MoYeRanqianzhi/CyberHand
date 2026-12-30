"""Type for the native-resolution master and the GitHub release insert."""
from functools import lru_cache
import os
from pathlib import Path

import numpy as np
from PIL import Image, ImageDraw, ImageFont
from reels import font

# All design measurements are in 1080-line units. Render directly on
# a native UHD canvas, including captions; never enlarge UI bitmaps.
D = 2


@lru_cache(None)
def mono(px, bold=False):
    folder = Path(os.environ.get("WINDIR", "C:/Windows")) / "Fonts"
    return ImageFont.truetype(str(folder / ("consolab.ttf" if bold else "consola.ttf")), px)


def size(box):
    return tuple(round(s*D) for s in box)


class Art:
    def __init__(self, w=1920, h=1080, paper=None, image=None):
        self.im = image if image is not None else Image.new(
            "RGBA" if paper is None else "RGB", size((w,h)), paper)
        self.draw = ImageDraw.Draw(self.im)

    def box(self, x, y, w, h, color, r=0, rim=None, line=1):
        self.draw.rounded_rectangle(size((x,y,x+w,y+h)), round(r*D), color, rim, max(1,round(line*D)))

    def dot(self, x, y, r, color, rim=None, line=1):
        self.draw.ellipse(size((x-r,y-r,x+r,y+r)), color, rim, width=max(1,round(line*D)))

    def rule(self, x1,y1,x2,y2,color,w=1):
        self.draw.line(size((x1,y1,x2,y2)), color, max(1,round(w*D)), joint="curve")

    def text(self, x,y,s,px,ink,weight=500,face=None,align="lm",track=0):
        if face is None:
            face = "zh" if any(ord(c)>300 for c in s) else "en"
        f = mono(round(px*D),weight>=600) if face=="code" else font(face, round(px*D),weight)
        if not track:
            self.draw.text(size((x,y)), s, ink, f, anchor=align)
        else:
            advances = [f.getlength(c)+track*D for c in s]
            a = x*D - (sum(advances)-track*D)*{"l":0,"m":.5,"r":1}[align[0]]
            for c, dx in zip(s, advances):
                self.draw.text((round(a),round(y*D)), c, ink, f, anchor="l"+align[1])
                a+=dx
        return f.getlength(s)/D+(len(s)-1)*track

    def paste(self, image,x,y,w,h,r=0):
        b = image.resize(size((w,h)), Image.Resampling.LANCZOS)
        matte = None
        if r:
            matte = Image.new("L", b.size)
            ImageDraw.Draw(matte).rounded_rectangle((0,0,b.width-1,b.height-1), r*D, 255)
        self.im.paste(b,size((x,y)),matte)

    def tick(self, x,y,k,col,w=3):
        self.rule(x-k*.48,y-.02*k,x-k*.14,y+.31*k,col,w)
        self.rule(x-k*.14,y+.31*k,x+k*.50,y-.36*k,col,w)


def wordmark():
    """Individual coverage planes let the two lines settle independently."""
    a=Art(1200,300,"black")
    a.text(600,94,"CyberHand",160,"#ff0000",670,"brand","mm",-6)
    a.text(600,235,"给 AI 一双手",47,"#00ff00",460,"zh","mm",3.5)
    return np.asarray(a.im)[:,:,:2].copy()


def release():
    """A designed dark-mode release view, using the exact public tag and
    headings for the production revision. No publishing controls or calls.
    The address itself is the only place we typeset the repository URL.
    """
    a=Art(paper="#0d1117")
    fg, muted, line, link, yes = "#f0f6fc","#9199a4","#333a44","#58a6ff","#52d373"
    bar="#03070c"
    a.box(0,0,1920,97,"#181d25")
    for i, col in enumerate(("#fb605b","#f6b73c","#34cb4b")):
        a.dot(46+i*29,48,8,col)
    for i in range(2):
        x,y=179+i*54,48
        sign=1-2*i
        a.rule(x+sign*8,y-11,x-sign*4,y,muted,2.5)
        a.rule(x-sign*4,y,x+sign*8,y+11,muted,2.5)
    a.box(302,18,1322,60,"#0c1119",30,"#343b45")
    # Location icon and canonical project address. Keep the contrast high
    # enough to be read at 1080p without opening an unrelated title card.
    a.box(472,42,19,16,None,4,muted,2)
    a.box(476,33,11,13,None,5,muted,2)
    left=a.text(516,48,"github.com/MoYeRanqianzhi/CyberHand",31,fg,550)
    a.text(516+left,48,"/releases",31,muted,470)
    for i in range(3):
        a.dot(1830+i*13,48,3,muted)
    a.box(0,98,1920,152,bar)
    a.box(64,124,45,45,None,11,line,1.5)
    for i in range(3): a.rule(76,139+7*i,97,139+7*i,muted,2)
    a.text(136,146,"GitHub",37,fg,770,track=-1.4)
    a.text(317,146,"MoYeRanqianzhi",26,fg,500)
    a.text(532,146,"/",26,muted,460)
    a.text(560,146,"CyberHand",26,fg,670)
    a.box(1428,124,358,45,None,9,line,1.3)
    a.text(1449,147,"Type  /  to search",20,muted,430)
    a.dot(1834,146,22,"#8ddeff")
    for i, (x,s) in enumerate(((66,"< >   Code"),(245,"Issues"),(386,"Pull requests"),(613,"Actions"),
                               (771,"Projects"),(931,"Security"),(1088,"Insights"))):
        a.text(x,211,s,23,fg if not i else "#d5dae1",550 if not i else 440)
    a.rule(0,250,1920,250,line)
    a.box(58,246,140,4,"#fb765a",2)
    a.box(151,298,1618,75,"#0d1117")
    a.box(153,294,191,55,"#206fda",11)
    a.text(249,321,"Releases",25,"white",600,align="mm")
    a.text(396,321,"Tags",25,muted,500,align="mm")
    a.rule(150,375,1772,375,line)
    a.dot(165,430,10,yes)
    a.text(192,430,"Published",24,fg,550)
    a.text(153,487,"github-actions",23,muted,470)
    a.text(153,544,"v0.1.0-alpha.17",22,link,500,"code")
    a.text(153,587,"953ac4a",22,muted,480,"code")
    a.box(437,414,1336,760,None,17,line,1.6)
    a.text(488,501,"CyberHand v0.1.0-alpha.17",61,fg,650,track=-1.45)
    a.rule(487,577,1724,577,line)
    a.text(488,643,"本版更新",38,fg,650)
    a.rule(489,695,1724,695,line)
    for i,(sub,desc) in enumerate((
            ("macOS 14 及以上版本","支持 Apple Silicon 与 Intel 原生构建"),
            ("液态玻璃界面","可调整浮窗的玻璃效果与文字颜色"),
            ("指令与附件","优化指令菜单、模型筛选和文件选择"),
            ("浏览器与自动化测试","运行脚本，查看测试步骤、附件和追踪记录"))):
        y=748+i*67
        a.dot(510,y,4,fg)
        w=a.text(534,y,sub,27,fg,650)
        a.text(567+w,y,desc,26,"#c7d0dc",430)
    a.rule(487,1010,1724,1010,line)
    a.text(492,1056,"Assets",28,fg,600)
    return np.asarray(a.im)
