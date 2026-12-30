"""The production version of the studio, photographed at 5x density.

The operators still work at the original product film's coordinates.
Adapted from the project's own promo-video (73e6166) film/desk.py. Its
icons, color wheels and calibrated display layout form the mechanical
bed. Every shot, clip, title, waveform and effect now refers to All Hands.
The other worktree is never written to, even for generated media.
"""
from functools import lru_cache
import math
from pathlib import Path
import sys

from PIL import Image, ImageDraw, ImageFont
import numpy as np
from argparse import ArgumentParser
from hashlib import sha256
import json
import soundfile as sf

from timeline import (CACHE, ROOT, INK, OPTICS, HERE, NATIVE, REEL, RATE,
                      FRAMES, master_frame, read, choose)
from paint import fitted

S = 5


def ruler(frame):
    """One picture at one point on the full-duration 1680-unit ruler."""
    return 160.+1680.*frame/FRAMES


def lengthcode(frames):
    seconds,f=divmod(frames,60)
    return f"{seconds//60:02d}:{seconds%60:02d}:{f:02d}"


IVORY = "e7eaf1"
TEXT = "bcc4cf"
DIM = "8c97a6"
EDGE = "354051"
PANEL = "1b2330"
BLACK = "080f18"
MINT = "67e6d2"


@lru_cache
def font(size, weight=500, family="sans"):
    names = {
        "sans": "NotoSansSC-VF.ttf",
        "latin": str(INK / "assets" / "Manrope.ttf"),
        "mono": "consola.ttf",
    }
    f = ImageFont.truetype(names[family], round(size * S))
    if family != "mono":
        f.set_variation_by_axes([weight])
    return f


def col(s):
    return "#" + s


def v(*q):
    return tuple(round(x * S) for x in q)


def wheel(d):
    yy, xx = np.ogrid[-1 : 1 : complex(d), -1 : 1 : complex(d)]
    angle = np.arctan2(yy, xx)
    rgb = np.cos(angle[:, :, None] + np.array([2.03, -2.159, 0.0])[None, None, :])
    r = np.sqrt(xx * xx + yy * yy)
    value = 0.5 + 0.46 * rgb
    value = value * (r[:, :, None] ** 1.07 * 0.73) + np.clip(1.0 - r[:, :, None], 0.0, 1.0) * 0.18
    rim = np.clip((r - 0.87) * 16.0, 0, 1)
    value += rim[:, :, None] * 0.27
    rgba = np.concatenate([value, np.clip((1.0 - r) * d * 0.5, 0, 1)[:, :, None]], axis=2)
    return Image.fromarray(np.uint8(255 * np.clip(rgba, 0.0, 1.0)))


class Deck:
    def __init__(self, w, h, lang, background=BLACK):
        self.lang=lang
        self.image = Image.new("RGB", v(w, h), col(background))
        self.d = ImageDraw.Draw(self.image)

    def rect(self, x, y, w, h, color, r=0, outline=None, weight=1):
        self.d.rounded_rectangle(
            v(x, y, x + w, y + h),
            r * S,
            fill=col(color) if color else None,
            outline=col(outline) if outline else None,
            width=round(weight * S),
        )

    def circle(self, x, y, r, color, weight=0):
        self.d.ellipse(
            v(x - r, y - r, x + r, y + r),
            fill=None if weight else col(color),
            outline=col(color) if weight else None,
            width=round(weight * S),
        )

    def line(self, pts, color=TEXT, size=1.3):
        self.d.line([v(x, y) for x, y in pts], fill=col(color), width=round(size * S), joint="curve")

    def poly(self, pts, color=TEXT):
        self.d.polygon([v(x, y) for x, y in pts], col(color))

    def text(self, x, y, words, size=14, color=TEXT, anchor="lm", weight=500, family="sans"):
        if self.lang=="en" and any("\u3400"<=ch<="\u9fff" for ch in words):
            # A missing translation in a thumbnail is a print error too.
            words=WORDS[words]
        self.d.text(v(x, y), words, font=font(size, weight, family), fill=col(color), anchor=anchor)

    def code(self, x, y, words, size=14, color=TEXT, anchor="lm"):
        self.text(x, y, words, size, color, anchor, 500, "mono")

    def chevron(self, x, y, color=TEXT):
        self.line([(x - 4, y - 2), (x, y + 2), (x + 4, y - 2)], color, 1.65)

    def image_at(self, idx, x, y, w, h, r=3):
        original=self.photo(idx)
        # Keep the full signup figure legible even in narrow filmstrip
        # cells. Cropping off the first digit changes the claimed total.
        center=(.12,.5) if idx in (3500,3901) else (.75,.5) if idx==3016 else (.5,.5)
        pic=fitted(original,*v(w,h),at=center)
        mask=Image.new("L",pic.size,0)
        ImageDraw.Draw(mask).rounded_rectangle((0,0,pic.width-1,pic.height-1),round(r*S),255)
        self.image.paste(pic,v(x,y),mask)

    def glyph(self, name, x, y, c=TEXT, k=1):
        def line(*p, s=1.55):
            self.line([(x + i * k, y + j * k) for i, j in p], c, s * k)

        if name == "search":
            self.circle(x - k * 1.6, y - k * 1.6, k * 5.4, c, k * 1.65)
            line((2, 2), (7, 7))
        elif name == "cut":
            for a in [-1, 1]:
                self.circle(x - 6 * k, y + 4 * k * a, 2.75 * k, c, 1.65 * k)
                line((-4, 3 * a), (8, -6 * a))
        elif name == "eye":
            line(
                (-9, 0),
                (-6, -3),
                (-2, -5),
                (2, -5),
                (6, -3),
                (9, 0),
                (6, 3),
                (2, 5),
                (-2, 5),
                (-6, 3),
                (-9, 0),
            )
            self.circle(x, y, 2.8 * k, c)
        elif name == "lock":
            self.rect(x - 5.5 * k, y - 1 * k, 11 * k, 8 * k, None, 1.5 * k, c, 1.52 * k)
            line((-3.5, -1), (-3.5, -5), (-2, -7), (2, -7), (3.5, -5), (3.5, -1))
        elif name == "db":
            line((-9, -3), (-5, -3), (-1, -7), (-1, 7), (-5, 3), (-9, 3), (-9, -3))
            for a in [4.0, 8.0]:
                self.d.arc(
                    v(x - a * k, y - a * k, x + a * k, y + a * k), -55, 55, col(c), round(1.64 * k * S)
                )
        elif name == "snap":
            line((-6, -7), (-6, 3), (-4, 6), (-2, 7), (2, 7), (4, 6), (6, 3), (6, -7), s=3.5)
            line((-8, -3), (8, -3), s=0.9)
        elif name == "folder":
            line((-9, 6), (-9, -7), (-2, -7), (1, -4), (9, -4), (9, 6), (-9, 6))
        elif name == "full":
            for a in [-1, 1]:
                for b in [-1, 1]:
                    line((3 * a, 8 * b), (8 * a, 8 * b), (8 * a, 3 * b))
        elif name == "grid":
            for a in [-1, 1]:
                for b in [-1, 1]:
                    self.rect(x + 4.1 * k * a - 3 * k, y + 4.1 * k * b - 3 * k, 6 * k, 6 * k, c, 1)
        elif name == "diamond":
            line((-6, 0), (0, -6), (6, 0), (0, 6), (-6, 0))
        elif name == "film":
            self.rect(x - 8 * k, y - 6.3 * k, 16 * k, 12.6 * k, None, 1.6 * k, c, 1.5 * k)
            for a in [-1, 1]:
                line((5 * a, -6), (5 * a, 6))
                for b in [-1, 1]:
                    line((5 * a, 2 * b), (8 * a, 2 * b))
        elif name == "note":
            line((-4, 6), (-4, -5), (6, -8), (6, 3))
            line((-4, -3), (6, -6))
            self.circle(x - 6 * k, y + 5 * k, 2.7 * k, c)
            self.circle(x + 4 * k, y + 2 * k, 2.7 * k, c)
        elif name == "fade":
            line((-9, 6), (-9, -6), (9, -6), (9, 6), (-9, 6), (-1, 0), (-9, -6))
            line((9, -6), (1, 0), (9, 6))
        elif name == "undo":
            line((-8, 0), (1, 0), (5, 1), (7, 4), (7, 8))
            line((-3, -5), (-8, 0), (-3, 5))
        elif name == "arrow":
            line((-7, -8), (-2, 8), (1, 2), (8, -1), (-7, -8))
        elif name == "route":
            line((-8, 6), (-2, -2), (2, 2), (8, -7))
            for i, j in [(-8, 6), (-2, -2), (2, 2), (8, -7)]:
                self.circle(x + i * k, y + j * k, 1.9 * k, c)
        elif name == "more":
            for a in [-1, 0, 1]:
                self.circle(x + 5 * a * k, y, 1.32 * k, c)

    def waveform(self,x,y,w,h,color,track):
        # Min/max buckets come from the score, beat and sound stems over
        # this exact portion of the master. Use a pair of continuous
        # curves so even the sub-frame bass tail has an unbroken edge.
        stem,start,stop=track if isinstance(track,tuple) else (track,160,1840)
        scale=len(self.audio_data[stem])/1680
        samples=self.audio_data[stem][round((start-160)*scale):round((stop-160)*scale)]
        n=max(3,round(w*3.2))
        level=np.abs(samples[:len(samples)//n*n].reshape(n,-1)).max(axis=1)
        value=np.maximum(.32,(level/max(1.e-5,level.max()))**.665*h*.464)
        pts=[(x+j*w/(n-1),y-z) for j,z in enumerate(value)]
        pts.extend((x+j*w/(n-1),y+value[j]) for j in range(n-1,-1,-1))
        self.poly(pts,color)
        self.line([(x,y),(x+w,y)],color,.42)

    def strip(self,x,y,w,h,idx,frames=4):
        shots=SCENES[idx]
        for j,i in enumerate(np.linspace(0,len(shots)-1,frames)):
            self.image_at(shots[round(i)],x+j*w/frames,y,w/frames-.49,h,0)

    def clip(self, x, y, w, h, color, title, idx, frames):
        self.rect(x, y, w, h, color, 4)
        self.glyph("film", x + 13, y + 10, "deebff", 0.74)
        self.text(x + 25, y + 9, title, 12.3, "f2f5ff", weight=535)
        self.strip(x + 2, y + 20, w - 4, h - 22, idx, frames)

    def audio(self, x, y, w, h, title, track, color="16514f", wave="5edbc1"):
        self.rect(x, y, w, h, color, 4)
        self.glyph("note", x + 12, y + 10, "d9fcff", 0.7)
        self.text(x + 23, y + 9, title, 12.2, "daeff2", weight=525)
        self.waveform(x + 3, y + h * 0.65, w - 6, h * 0.63, wave, track)

    def top(self):
        self.rect(0, 0, 1920, 48, "151a21")
        for i in range(3):
            x, y = 17 + i * 8, 12 + abs(1 - i) * 4
            self.poly([(x, y), (x + 6, y), (x + 6, y + 16), (x, y + 21)], ["5e98ff", MINT, "e5f4e9"][i])
        self.text(54, 23, "序影", 17, IVORY, weight=635)
        self.line([(110, 15), (110, 33)], EDGE)
        for i, label in enumerate(["媒体", "剪辑", "调色", "混音"]):
            x = 145 + i * 70
            self.text(x, 23, label, 14.1, MINT if i == 1 else TEXT, "mm", 555)
        self.rect(194, 45, 42, 2.1, MINT, 1)
        self.text(961, 23, "CyberHand 宣传片   /   一起动手    ·    主序列", 16, IVORY, "mm", 575)
        self.glyph("grid", 1674, 24, DIM, 0.88)
        self.text(1694, 23, "工作区", 13.8)
        self.chevron(1775, 24)
        self.rect(1793, 8, 110, 32, MINT, 6)
        self.line([(1817, 28), (1817, 17), (1812, 22)], "102630", 1.7)
        self.line([(1817, 17), (1822, 22)], "102630", 1.7)
        self.line([(1810, 27), (1810, 31), (1824, 31), (1824, 27)], "102630", 1.65)
        self.text(1833, 23, "导出", 15.4, "0e2429", weight=645)
        self.chevron(1891, 24, "14313b")

    def bin(self):
        self.rect(4, 53, 455, 589, PANEL, 6)
        for i, (name, icon) in enumerate(
            zip(["项目媒体", "音频", "转场", "字幕"], ["folder", "note", "fade", None])
        ):
            x = [26, 149, 242, 334][i]
            c = MINT if i == 0 else DIM
            if icon:
                self.glyph(icon, x, 77, c)
            else:
                self.text(x, 76, "T", 18, c, "mm", 640, "latin")
            self.text(x + 17, 76, name, 14.6, c, weight=570)
        self.glyph("more", 432, 78)
        self.line([(5, 101), (458, 101)], EDGE, 1)
        self.chevron(25, 124)
        self.text(42, 123, "原始素材", 14.6, IVORY, weight=550)
        self.code(128, 125, "09", 13.5, DIM)
        self.glyph("search", 358, 124, DIM, 0.88)
        self.glyph("grid", 393, 124, MINT, 0.83)
        for j in [-5, 0, 5]:
            self.line([(419, 124 + j), (432, 124 + j)], DIM, 1.55)
        takes = [
            (34, "光标群", "00:01:40"), (877, "双鲤", "00:10:50"), (466,"画室","00:03:00"),
            (180, "桌面浮窗","00:02:30"), (696, "点睛","00:01:40"), (3500,"演示稿",lengthcode(REEL["burst"]-REEL["desk"])),
            (3840,"发布会",lengthcode(REEL["buy"]-REEL["burst"])),
            (4560,"比价",lengthcode(REEL["two"]-REEL["buy"])),
            (6105,"源代码",lengthcode(REEL["made"]-REEL["build"])),
        ]
        for j, (idx, title, duration) in enumerate(takes):
            x, y = 18 + 146 * (j % 3), 149 + 99 * (j // 3)
            self.image_at(idx, x, y, 133, 73, 5)
            self.rect(x + 66, y + 54, 63, 16, "141a23", 3)
            self.code(x + 97.5, y + 62, duration, 11.9, "ecf3fa", "mm")
            self.text(x + 1, y + 84, title, 13.15, TEXT)
            self.circle(x + 125, y + 85, 2.5, ["669aff", MINT, "d8acfa"][j % 3])
        self.line([(17, 449), (445, 449)], EDGE, 1)
        for i, name in enumerate(["一起动手", "打击 · 律动", "笔触 · 水面"]):
            y = 479 + i * 56
            c = [MINT, "98bcff", "eac180"][i]
            self.rect(15, y - 23, 431, 46, "222a35", 5)
            self.glyph("note", 37, y, c)
            self.text(58, y - 9, name, 13.8, IVORY, weight=530)
            self.code(58, y + 10, "48 kHz   "+lengthcode(60*round(FRAMES/60))[:5], 12.35, DIM)
            self.waveform(180, y, 226, 33, c, i + 1)
            self.text(427, y - 1, "+", 19, IVORY, "mm")

    def monitor(self):
        self.rect(465, 53, 990, 589, "101319", 6)
        self.text(485, 69, "节目", 13.9, IVORY, weight=570)
        self.chevron(560, 70)
        self.code(1433, 71, "3840 × 2160   /   60 fps", 13.4, DIM, "rm")
        self.rect(504, 86, 912, 513, BLACK)
        self.code(611, 620, "/  00:"+lengthcode(FRAMES), 14.5, DIM)
        x, y = 960, 620
        for a in [-1, 1]:
            self.poly([(x + 43 * a, y - 6), (x + 43 * a, y + 6), (x + 52 * a, y)], TEXT)
            self.rect(x + 54 * a, y - 6, 1.6, 12, TEXT)
            self.glyph("diamond", x + a * 92, y, DIM, 0.94)
        self.poly([(954, 612), (954, 628), (968, 620)], IVORY)
        self.text(1234, 619, "适合", 13.4)
        self.chevron(1278, 620)
        self.glyph("db", 1383, 619, DIM, 0.93)
        self.glyph("full", 1426, 620)

    def inspector(self):
        self.rect(1461, 53, 455, 589, PANEL, 6)
        for j, name in enumerate(["视频", "音频", "变速", "调色", "动画"]):
            self.text(1500 + j * 78, 76, name, 14.6, MINT if j == 3 else TEXT, "mm", 550)
        self.rect(1713, 98, 43, 2, MINT, 1)
        self.line([(1462, 101), (1913, 101)], EDGE, 1)
        self.chevron(1484, 124)
        self.text(1500, 123, "曲线", 15, IVORY, weight=565)
        for j, c in enumerate([IVORY, "ee6e63", "71d59a", "7bafff"]):
            self.circle(1752 + 29 * j, 124, 6.2, c)
        self.glyph("more", 1887, 124)
        self.rect(1483, 147, 408, 188, "10141b", 3, "3a4553", 0.9)
        # An RGB histogram measured from the koi frame. Rotate the density
        # vertically so the top of the graph is the high-count end.
        pix = np.asarray(self.photo(877).resize((690, 388))).reshape(-1, 3)
        values = []
        for k in range(3):
            freq = np.bincount(pix[:, k], minlength=256)
            values.append(np.convolve(freq.astype(float) ** 0.77, [0.18, 0.64, 0.18], "same"))
        data = np.array(values)
        for i in range(256):
            rows = np.int32(146 * data[:, i] / data.max())
            for j in sorted(rows, reverse=True):
                c = (np.array([19, 25, 33]) + np.array([72, 96, 129]) * (rows >= j)).astype(int)
                shade = "".join(f"{int(u):02x}" for u in c)
                self.line([(1486 + i * 1.574, 333), (1486 + i * 1.574, 333 - j)], shade, 1.76)
        for j in range(1, 8):
            self.line([(1484 + j * 50.75, 148), (1484 + j * 50.75, 334)], "3c4755", 0.58)
        for j in range(1, 4):
            self.line([(1484, 148 + j * 46.5), (1890, 148 + j * 46.5)], "44505c", 0.64)
        self.line([(1485, 332), (1888, 150)], "5a6876", 0.95)
        self.chevron(1484, 360)
        self.text(1500, 359, "基础调整", 14.7, IVORY, weight=565)
        self.glyph("route", 1880, 359, DIM, 0.87)
        for j, (title, colors) in enumerate(
            [
                ("色温", ("6093f8", "f9bf70")),
                ("对比度", ("646c79", "c6d1dd")),
                ("饱和度", ("8b93a0", "69ecd0")),
            ]
        ):
            y = 392 + 33 * j
            self.text(1486, y - 1, title, 13.8 if self.lang=="zh" else 12.8)
            a, b = [np.array(list(bytes.fromhex(c))) for c in colors]
            for i in range(256):
                c = "".join(f"{int(u):02x}" for u in (a * (1 - i / 255) + b * i / 255))
                self.line([(1569 + i, y - 1.5), (1569 + i, y + 1.5)], c, 1.3)
            self.glyph("diamond", 1879, y, DIM, 0.825)
        self.line([(1484, 481), (1893, 481)], EDGE)
        palette = wheel(105 * S)
        for j, name in enumerate(["阴影", "中间调", "高光"]):
            x = 1548 + 141 * j
            self.image.paste(palette, v(x - 52.5, 494), palette)
            self.line([(x - 5, 547), (x + 5, 547)], "adb7c5", 0.87)
            self.line([(x, 542), (x, 552)], "adb7c5", 0.87)

            self.text(x, 618, name, 13, TEXT, "mm")

    def timeline(self):
        self.rect(4, 648, 1912, 428, "171c23", 6)
        self.rect(4, 648, 1912, 45, "202731", 5)
        self.text(21, 669, "主序列", 14.4, IVORY, weight=550)
        self.chevron(106, 670)
        self.line([(124, 658), (124, 681)], "3d4754")
        for i, name in enumerate(["arrow", "undo", "cut", "snap", "fade", "route", "diamond", "lock"]):
            x = 164 + i * 48
            if i == 0:
                self.rect(x - 15, 655, 30, 30, "274244", 6)
            self.glyph(name, x, 670, MINT if i in (0, 3) else TEXT, 1.07)
        self.glyph("search", 1581, 670, TEXT, 0.93)
        self.code(1617, 671, "−", 22)
        self.rect(1642, 669, 135, 2.5, "4c5661")
        self.rect(1642, 669, 82, 2.5, MINT)
        self.circle(1724, 670, 5.6, IVORY)
        self.code(1795, 671, "+", 21)
        self.glyph("full", 1842, 670)
        self.glyph("more", 1887, 670)
        self.glyph("film", 33, 712, TEXT, 0.88)
        self.code(54, 712, "60 FPS", 13.5, DIM)
        for j in range(FRAMES//30+1):
            x = ruler(30*j)
            if j % 10 == 0:
                self.code(x, 703, f"{j//120:02d}:{(j//2)%60:02d}", 12.8, TEXT, "mm")
            self.line([(x, 727), (x, 727 - (13 if j % 10 == 0 else 8 if j % 2 == 0 else 4))], DIM, 0.84)
        for j, (name, y, h) in enumerate(
            [
                ("T1", 745, 31),
                ("V2", 791, 56),
                ("V1", 860, 77),
                ("A1", 921, 43),
                ("A2", 969, 52),
                ("A3", 1029, 57),
            ]
        ):
            self.rect(7, y - h / 2, 1849, h - 1.2, "232a33" if j % 2 == 0 else "202630", 1)
            self.rect(7, y - h / 2, 142, h - 1.2, "2b333e", 2)
            self.code(29, y + 1, name, 15.2, IVORY)
            self.glyph("lock", 81, y, DIM, 0.83)
            self.glyph("eye" if j < 3 else "db", 119, y, TEXT, 0.86)
        self.line([(149, 697), (149, 1059)], EDGE, 1)
        self.line([(8, 898), (1858, 898)], "485866", 1.9)
        self.rect(153, 1064, 1687, 5, "252d38", 3)
        self.rect(153, 1064, 1112, 5, "536170", 3)
        for j in range(2):
            self.rect(1871 + 14 * j, 739, 9, 311, "090e11", 2)
        for i, value in enumerate(["0", "-6", "-12", "-18", "-24", "-36", "-48"]):
            self.code(1905, 744 + 45 * i, value, 10.1, DIM, "mm")

        # Derive each cut and both docking slots from the same source
        # clock. The audio strips below use these bounds in sample space.
        for x,w,name in [(164,78,"CyberHand"), (257,94,"一笔一画"), (566,62,"发布会"),
                         (661,108,"语音改期"), (851,86,"演示稿"), (1035,85,"批量比价"),
                         (1127,98,"cyberhand run"),(1238,67,"CLI"), (1363,96,"持续模式"),
                         (1538,69,"GitHub"), (1725,107,"CyberHand")]:
            self.rect(x,732,w,26,"594277",4)
            self.text(x+7,744,name,11.7,"efdaff")
        for start,end,name,i,count in [
            ("open","water","片头",0,1),("cut","show","剪辑台",2,4),
            ("show","buy","发布会",3,9),("buy","two","批量比价",4,5),
            ("two","build","模型",5,3),("build","made","开发",6,3),
            ("made","wall","GitHub",7,2)]:
            x=round(ruler(REEL[start]))+1
            w=round(ruler(REEL[end]))-x-1
            self.clip(x,823,w,73,"29548a" if i%2==0 else "335c99",name,i,count)
        for x,_,w,_ in (LAND["reel"],LAND["tail"]):
            self.rect(x,823,w,73,"131d29",4,"384354",.93)
        for x,w,name,i,count in [(162,171,"柔光",0,4),(889,193,"产品特写",4,5),
                                  (1147,209,"反射",5,5),(1591,242,"光晕",0,6)]:
            self.clip(x,766,w,51,"3d477c",name,i,count)
        def cue(x,w,name):
            self.audio(x,902,w,38,name,(2,x,x+w),"133f50","74d3f1")
        cue(163,213,"鼓点")
        cue(397,263,"打击 · 律动")
        cue(662,210,"节拍")
        cue(892,241,"节拍")
        cue(1168,245,"低音")
        cue(1448,344,"尾奏")
        self.audio(1121,944,451,50,"变奏",(1,1121,1572))
        self.audio(1576,944,264,50,"一起动手",(1,1576,1840))
        for x,w,name in [(166,104,"轻触"),(406,182,"吸附"),(620,123,"翻页"),
                         (909,191,"玻璃"),(1206,143,"键盘"),(1406,142,"提交"),
                         (1586,237,"回响")]:
            self.audio(x,1006,w,45,name,(3,x,x+w),"40335d","ba9de8")

    @lru_cache(maxsize=80)
    def photo(self,n):
        # At most one UHD source is unpacked at once. Cache the bin-scale
        # reduction. The recursive strip consists of actual workbench
        # crops, collected in a second pass below, never future frames.
        if n<0:
            return self.recursion[-1-n]
        file=master_frame(self.lang,n)
        if self.study and not file.exists():
            file=master_frame(self.lang,180 if n<100 else [1784,4034,5509][int(n>=REEL["buy"])+int(n>=REEL["build"])])
        with Image.open(file) as im:
            im.thumbnail((930,524),Image.Resampling.LANCZOS)
            return im.convert("RGB")

    def ticket(self,tag):
        # Each of these strips lives on its own plane. Its right edge can
        # unroll independently from the beat where the operator takes hold.
        x,y,w,h=LAND[tag]
        d=Deck(w,h,self.lang)
        d.audio_data=self.audio_data
        d.recursion=self.recursion
        d.study=self.study
        if tag=="reel":d.clip(0,0,w,h,"2962a3","双鲤",1,3)
        if tag=="score":d.audio(0,0,w,h,"一起动手   ·   原声",(1,x,x+w))
        if tag=="dissolve":d.clip(0,0,w,h,"454882","叠化 · 流光",0,8)
        if tag=="title":
            d.rect(0,0,w,h,"7653a5",4)
            d.text(10,12.6,"T    同时剪辑、配乐、调色",12.4,"fff2ff",weight=590)
        if tag=="fx":d.audio(0,0,w,h,"笔触 · 水面",(3,x,x+w),"463b68","d0b9ff")
        if tag=="tail":d.clip(0,0,w,h,"236386","片尾",8,5)
        if tag=="sync":d.audio(0,0,w,h,"改期",(3,x,x+w),"463b68","d0b9ff")
        return d.image


WORDS={
    "序影":"Reel","媒体":"Media","剪辑":"Edit","调色":"Color","混音":"Mix",
    "CyberHand 宣传片   /   一起动手    ·    主序列":"CyberHand   /   All Hands    ·    Main sequence",
    "工作区":"Layout","导出":"Export","项目媒体":"Project","音频":"Audio","转场":"Fades","字幕":"Titles",
    "原始素材":"Footage","光标群":"Cursors","双鲤":"Twin Koi","画室":"Studio","桌面浮窗":"Prompt",
    "点睛":"Detail","演示稿":"Slides","语音改期":"Voice update","改期":"New time","发布会":"Launch","比价":"Quotes","源代码":"Source",
    "一起动手":"All Hands","打击 · 律动":"Percussion","笔触 · 水面":"Water","节目":"Program",
    "适合":"Fit","视频":"Video","变速":"Speed","动画":"Motion","曲线":"Curves",
    "基础调整":"Basic correction","色温":"Temp","对比度":"Contrast","饱和度":"Saturation",
    "阴影":"Shadows","中间调":"Midtones","高光":"Highlights","主序列":"Sequence",
    "一笔一画":"Brushwork","项目资料":"Project","批量比价":"Compare","持续模式":"Persistent",
    "片头":"In","剪辑台":"Edit suite","模型":"Models","开发":"Code","柔光":"Soft light",
    "产品特写":"Product shots","反射":"Reflection","光晕":"Bloom","鼓点":"Beats","节拍":"Rhythm",
    "低音":"Bass","尾奏":"Coda","变奏":"Variation","轻触":"Click","吸附":"Snap","翻页":"Page",
    "玻璃":"Glass","键盘":"Keys","提交":"Commit","回响":"Echo","一起动手   ·   原声":"All Hands   ·   Score",
    "叠化 · 流光":"Crossfade   ·   Prism","T    同时剪辑、配乐、调色":"T    Edit, score and grade","片尾":"Outro","开场":"Fanfare"
}
SCENES=[
    [4,18,30,40,56,68,82,93], [368,469,532,696,878], [-1,-2,-3,-4],
    [1784,1944,2187,2426,2631,3016,3500,3644,3901],[4034,4190,4333,4533,4747],
    [4930,5080,5240,5315,5395],[5509,5638,5796,5998,6105],
    [6235,6398,6559],[12,33,54,76,98]
]


def landing(start,end):
    x=round(ruler(REEL[start]))+1
    return (x,823,round(ruler(REEL[end]))-x-1,73)


# The staging gap, the dropped clip and the cursor use the same coordinates.
LAND={
    "reel":landing("water","cut"),"score":(162,944,956,50),
    "dissolve":(393,766,344,51),"title":(362,732,198,26),
    "fx":(271,1006,132,45),"tail":landing("wall","end"),
    "sync":(749,1006,151,45)
}


def suite(lang,study):
    return CACHE/("suite-layout" if study else "suite")/lang


def develop(lang,study):
    target=suite(lang,study)
    target.mkdir(exist_ok=True,parents=True)
    desk=Deck(1920,1080,lang)
    desk.study=study
    desk.audio_data={}
    ledger={"language":lang,"layout":study,"shots":SCENES,"locations":LAND,
            "stems":{},"media":{},"files":{}}
    def store(key,image):
        file=target/(key+".png")
        image.save(file,compress_level=2)
        ledger["files"][key]=sha256(file.read_bytes()).hexdigest()
    for j,name in enumerate(["ensemble","beats","effects"],1):
        src=CACHE/"sound"/(name+".wav")
        if study and not src.exists():src=ROOT/".cache/launch/sound"/(("effects" if j>1 else "ensemble")+".wav")
        data,rate=sf.read(src,dtype="float32",always_2d=True)
        if not study:assert rate==RATE and len(data)==RATE*FRAMES//60
        desk.audio_data[j]=data.mean(axis=1)
        ledger["stems"][name]=sha256(src.read_bytes()).hexdigest()
    # A compact independently measured stereo envelope for the tiny meters.
    # The bus includes the three sources being cut, before the final limiter.
    f=RATE//60
    clean=np.stack([d[:f*FRAMES] for d in desk.audio_data.values()])
    meters=np.stack([clean[0]+.74*clean[1]+.4*clean[2],clean[0]+.62*clean[1]+.9*clean[2]])
    meters=np.max(np.abs(meters.reshape(2,-1,f)),axis=-1)
    level=np.maximum(0,1.+np.log10(np.maximum(1.e-6,meters/meters.max()))*20/48)
    ledger["meters"]=level.round(3).tolist()
    desk.top()
    desk.bin()
    desk.monitor()
    desk.inspector()
    # Photograph a reduced desk with a real program image for the clip
    # thumbnails. This avoids any dependence cycle in the final render.
    # Seed only the tiny inset within the proxy with the earlier painting.
    # Its parent must already have all six tracks, otherwise the bottom
    # half of the recursive clip in the main strip would still be empty.
    desk.recursion=[desk.photo(877)]*4
    desk.timeline()
    proxy=desk.image.resize((1920,1080),Image.Resampling.LANCZOS)
    proxy.paste(desk.photo(877).resize((912,513)),(504,86))
    desk.recursion=[proxy.crop(r) for r in [(504,86,1416,599),(60,4,1560,848),
                                             (1320,103,1902,430),(0,0,1920,1080)]]
    # Discard the seed reads with negative keys. Sources with positive
    # keys are cheap to re-read here and are counted in the ledger below.
    desk.photo.cache_clear()
    desk.timeline()
    for r,(u,y,w,h) in LAND.items():
        store(r,desk.ticket(r))
    store("desk",desk.image)
    if not study:
        for i in sorted(set(n for shot in SCENES for n in shot if n>=0)|
                        {34,877,466,180,696,3500,3840,4560,6105}):
            ledger["media"][i]=sha256(master_frame(lang,i).read_bytes()).hexdigest()
    (target/"suite.json").write_text(json.dumps(ledger,separators=(",",":")),encoding="utf-8")
    print(lang,target,len(ledger["media"]),"negatives",len(ledger["files"]),"plates",flush=True)
    Deck.photo.cache_clear()


if __name__=="__main__":
    p=ArgumentParser()
    p.add_argument("lang",choices=["zh","en","both"])
    p.add_argument("--layout",action="store_true",help="Temporary photo stand-ins only on the layout camera")
    a=p.parse_args()
    for lang in (["zh","en"] if a.lang=="both" else [a.lang]):
        develop(lang,a.layout)
