"""A photographed edit suite. Type, thumbnails, audio, icons and tracks are
laid out at three times print scale. Moving clips live in a separate trim
bin so a cut can travel from a thumbnail to its lane on the same surface.
"""

from functools import lru_cache
import math
from pathlib import Path
import sys

from PIL import Image, ImageDraw, ImageFont
import numpy as np
from scipy.io import wavfile

from media import MEDIA, CLIPS, filename

ROOT = Path(__file__).resolve().parents[1]
S = 3
IVORY = "e7eaf1"
TEXT = "bcc4cf"
DIM = "8c97a6"
EDGE = "303742"
PANEL = "1b2028"
BLACK = "0b0e13"
MINT = "67e6d2"


@lru_cache
def font(size, weight=500, family="sans"):
    names = {
        "sans": "NotoSansSC-VF.ttf",
        "latin": str(ROOT / "assets" / "Manrope.ttf"),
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
    def __init__(self, w, h, background=BLACK):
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
        self.d.text(v(x, y), words, font=font(size, weight, family), fill=col(color), anchor=anchor)

    def code(self, x, y, words, size=14, color=TEXT, anchor="lm"):
        self.text(x, y, words, size, color, anchor, 500, "mono")

    def chevron(self, x, y, color=TEXT):
        self.line([(x - 4, y - 2), (x, y + 2), (x + 4, y - 2)], color, 1.65)

    def image_at(self, idx, x, y, w, h, r=3):
        with Image.open(filename(idx)) as original:
            pic = original.resize(v(w, h), Image.Resampling.LANCZOS)
        mask = Image.new("L", pic.size, 0)
        ImageDraw.Draw(mask).rounded_rectangle((0, 0, pic.width - 1, pic.height - 1), r * S, 255)
        self.image.paste(pic, v(x, y), mask)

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

    def waveform(self, x, y, w, h, color, seed=1, source=None):
        # A symmetric thumbnail is drawn from peaks of the corresponding
        # track. Percussion and air have distinct silhouettes in the bin.
        n = round(w * 1.03)
        rng = np.random.default_rng(seed)
        u = np.linspace(0.0, 1.0, n)
        if source is not None:
            buf = source[: len(source) // n * n].reshape(n, -1)
            level = np.max(abs(buf), axis=1)
            level = (level / max(1.0e-7, level.max())) ** 0.73
        else:
            level = 0.25 + 0.12 * np.cos(u * 33 + seed) + 0.54 * np.exp(-((u * (9 + seed)) % 1.0) * 3.7)
            level *= 0.31 + 0.78 * rng.random(n)
        for j, r in enumerate(level):
            a = max(0.37, h * 0.47 * r)
            self.line([(x + j * w / n, y - a), (x + j * w / n, y + a)], color, 0.72)

    def strip(self, x, y, w, h, idx, frames=4):
        clips = CLIPS[idx]
        # The first pass has no picture of the editing room yet. Its V1
        # lane contains source rushes, replaced by the finished nested cut.
        if idx == 3 and not self.recursive:
            clips = [177, 386, 912, 1260, 1487]
        for i, k in enumerate(np.linspace(0, len(clips) - 1, frames)):
            self.image_at(clips[round(k)], x + i * w / frames, y, w / frames - 0.4, h, 0)

    def clip(self, x, y, w, h, color, title, idx, frames):
        self.rect(x, y, w, h, color, 4)
        self.glyph("film", x + 13, y + 10, "deebff", 0.74)
        self.text(x + 25, y + 9, title, 12.3, "f2f5ff", weight=535)
        self.strip(x + 2, y + 20, w - 4, h - 22, idx, frames)

    def audio(self, x, y, w, h, title, track, color="16514f", wave="5edbc1"):
        self.rect(x, y, w, h, color, 4)
        self.glyph("note", x + 12, y + 10, "d9fcff", 0.7)
        self.text(x + 23, y + 9, title, 12.2, "daeff2", weight=525)
        self.waveform(x + 3, y + h * 0.65, w - 6, h * 0.63, wave, track, self.audio_data.get(track))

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
        self.text(961, 23, "CyberHand 宣传片   /   一笔山河    ·    主序列", 16, IVORY, "mm", 575)
        self.glyph("grid", 1674, 24, DIM, 0.88)
        self.text(1694, 23, "工作区", 13.8)
        self.chevron(1754, 24)
        self.rect(1793, 8, 105, 32, MINT, 6)
        self.line([(1817, 28), (1817, 17), (1812, 22)], "102630", 1.7)
        self.line([(1817, 17), (1822, 22)], "102630", 1.7)
        self.line([(1810, 27), (1810, 31), (1824, 31), (1824, 27)], "102630", 1.65)
        self.text(1839, 23, "导出", 15.4, "0e2429", weight=645)
        self.chevron(1881, 24, "14313b")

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
        self.code(114, 125, "09", 13.5, DIM)
        self.glyph("search", 358, 124, DIM, 0.88)
        self.glyph("grid", 393, 124, MINT, 0.83)
        for j in [-5, 0, 5]:
            self.line([(419, 124 + j), (432, 124 + j)], DIM, 1.55)
        takes = [
            (177, "流光", "00:04:48"),
            (386, "一声唤醒", "00:08:24"),
            (644, "声纹", "00:03:12"),
            (912, "青绿", "00:03:36"),
            (1078, "朱日", "00:02:24"),
            (1487, "一叶红帆", "00:05:36"),
            (2244, "汇编", "00:04:48"),
            (3158, "江上", "00:08:48"),
            (3467, "落版", "00:04:48"),
        ]
        for j, (idx, title, duration) in enumerate(takes):
            x, y = 18 + 146 * (j % 3), 149 + 99 * (j // 3)
            self.image_at(idx, x, y, 133, 73, 5)
            self.rect(x + 66, y + 54, 63, 16, "141a23", 3)
            self.code(x + 97.5, y + 62, duration, 11.9, "ecf3fa", "mm")
            self.text(x + 1, y + 84, title, 13.15, TEXT)
            self.circle(x + 125, y + 85, 2.5, ["669aff", MINT, "d8acfa"][j % 3])
        self.line([(17, 449), (445, 449)], EDGE, 1)
        for i, name in enumerate(["山河 · 原声", "唤醒 · 人声", "纸上行舟"]):
            y = 479 + i * 56
            c = [MINT, "98bcff", "eac180"][i]
            self.rect(15, y - 23, 431, 46, "222a35", 5)
            self.glyph("note", 37, y, c)
            self.text(58, y - 9, name, 13.8, IVORY, weight=530)
            self.code(58, y + 10, ["48 kHz   01:00", "24 kHz   00:13", "48 kHz   00:09"][i], 12.35, DIM)
            self.waveform(180, y, 226, 33, c, i + 1, self.audio_data.get(i + 1))
            self.text(427, y - 1, "+", 19, IVORY, "mm")

    def monitor(self):
        self.rect(465, 53, 990, 589, "101319", 6)
        self.text(485, 69, "节目", 13.9, IVORY, weight=570)
        self.chevron(532, 70)
        self.code(1433, 71, "3840 × 2160   /   60 fps", 13.4, DIM, "rm")
        self.rect(504, 86, 912, 513, BLACK)
        self.code(611, 620, "/  00:01:00:00", 14.5, DIM)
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
        # An RGB parade sampled from the graded river. Rotate the density
        # vertically so the top of the graph is the high-count end.
        with Image.open(filename(1487)) as ref:
            pix = np.asarray(ref.resize((690, 388))).reshape(-1, 3)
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
            self.text(1486, y - 1, title, 13.8)
            a, b = [np.array(list(bytes.fromhex(c))) for c in colors]
            for i in range(256):
                c = "".join(f"{int(u):02x}" for u in (a * (1 - i / 255) + b * i / 255))
                self.line([(1569 + i, y - 1.5), (1569 + i, y + 1.5)], c, 1.3)
            if j == 2:
                self.circle(1727, y, 5.8, IVORY)
            self.glyph("diamond", 1879, y, DIM, 0.825)
        self.line([(1484, 481), (1893, 481)], EDGE)
        palette = wheel(105 * S)
        for j, name in enumerate(["阴影", "中间调", "高光"]):
            x = 1548 + 141 * j
            self.image.paste(palette, v(x - 52.5, 494), palette)
            self.line([(x - 5, 547), (x + 5, 547)], "adb7c5", 0.87)
            self.line([(x, 542), (x, 552)], "adb7c5", 0.87)
            self.circle(x + [12, -7, 2][j], [550, 537, 544][j], 3.2, IVORY, 1.2)
            self.text(x, 618, name, 13, TEXT, "mm")

    def timeline(self):
        self.rect(4, 648, 1912, 428, "171c23", 6)
        self.rect(4, 648, 1912, 45, "202731", 5)
        self.text(21, 669, "主序列", 14.4, IVORY, weight=550)
        self.chevron(89, 670)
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
        for j in range(121):
            x = 160 + j * 14.0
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
        for x, w, title in [
            (192, 78, "CyberHand"),
            (310, 85, "一声唤醒"),
            (459, 66, "自动提交"),
            (569, 105, "一笔一画"),
            (1221, 174, "手写汇编"),
            (1721, 105, "CyberHand"),
        ]:
            self.rect(x, 732, w, 26, "594277", 4)
            self.text(x + 7, 744, title, 11.6, "efdaff")
        # Picture layers are cut at the same timecodes as the film.
        for x, w, title, i, count in [
            (161, 131, "流光", 0, 2),
            (531, 321, "一笔一画", 2, 5),
            (855, 299, "同屏协作", 3, 5),
            (1157, 300, "逐帧对照", 4, 5),
        ]:
            self.clip(x, 823, w, 73, "29548a" if i != 3 else "315697", title, i, count)
        for x, w, title in [(294, 236, "一声唤醒"), (1461, 243, "江上"), (1708, 131, "落版")]:
            self.rect(x, 823, w, 73, "151c25", 4, "384354", 0.93)
        self.rect(162, 766, 245, 51, "3d4576", 4)
        self.text(173, 776, "高光   ·   柔光", 12.4, "dcd9ff")
        self.strip(164, 787, 241, 28, 0, 5)
        self.audio(246, 902, 293, 38, "唤醒 · 人声", 2, "133f50", "74d3f1")
        self.audio(1184, 902, 274, 38, "金石 · 力度", 4, "133f50", "74d3f1")
        self.audio(1462, 902, 369, 38, "江面 · 风声", 5, "133f50", "74d3f1")
        self.audio(1430, 944, 405, 50, "山河 · 尾声", 6)
        self.audio(274, 1006, 114, 45, "轻触", 5, "42385f", "b19ee1")
        self.audio(542, 1006, 319, 45, "画笔 · 墨迹", 3, "42385f", "b19ee1")
        self.audio(1438, 1006, 236, 45, "水纹", 7, "42385f", "b19ee1")
        self.audio(1692, 1006, 131, 45, "落款", 9, "42385f", "b19ee1")

    def shelves(self):
        self.clip(8, 8, 235, 73, "2d659e", "一声唤醒", 1, 4)
        self.audio(8, 96, 994, 50, "山河 · 原声", 1)
        self.clip(8, 160, 243, 73, "26698a", "江上", 5, 4)
        self.rect(8, 248, 238, 27, "695190", 3)
        self.text(17, 261, "T    十个光标，同屏协作", 12.5, "fff2ff", weight=565)
        self.audio(8, 288, 275, 45, "纸上行舟", 3, "483962", "c7acf8")
        self.clip(8, 352, 131, 73, "315491", "落版", 6, 2)
        self.clip(8, 448, 346, 51, "464880", "叠化 · 流光", 0, 8)
        self.audio(8, 512, 276, 50, "山河 · 过门", 8)
        for i, digit in enumerate("0123456789:"):
            self.code(16 + i * 22, 550 + 42, digit, 16.2, "ffffff", "mm")

    def save(self, name):
        self.image.save(MEDIA / (name + ".png"), compress_level=2)


def atlas():
    # Preserve all transparent padding. Glyph widths differ between
    # names, although every tip uses the same (80,80) anchor.
    sheet = Image.new("RGBA", (700 * 2, 380 * 10))
    for i in range(10):
        for j in range(2):
            p = Image.open(ROOT / "assets" / "agents" / f"agent-{i}-{j}.png")
            sheet.paste(p, (j * 700, i * 380))
    raw = np.asarray(sheet).copy()
    raw[:, :, :3] = np.rint(raw[:, :, :3] * (raw[:, :, 3:] / 255))
    Image.fromarray(raw).save(MEDIA / "agents.png", compress_level=2)


def build(recursive):
    data = {}
    for k, file in [
        (2, ROOT / "assets" / "dialogue.wav"),
        (1, ROOT / ".cache" / "music.wav"),
        (3, ROOT / ".cache" / "foley.wav"),
    ]:
        if file.exists():
            rate, samples = wavfile.read(file)
            if samples.ndim == 2:
                samples = samples.mean(axis=1)
            if k == 2:
                samples = samples[round(3.1 * rate) :]
            if k == 3:
                samples = samples[round(25.8 * rate) : round(35.6 * rate)]
            data[k] = samples.astype(float)
    desk = Deck(1920, 1080)
    desk.recursive = recursive
    desk.audio_data = data
    desk.top()
    desk.bin()
    desk.monitor()
    desk.inspector()
    desk.timeline()
    desk.save("suite")
    rack = Deck(1024, 624, "000000")
    rack.audio_data = data
    rack.shelves()
    rack.save("rack")
    atlas()


if __name__ == "__main__":
    build("--nested" in sys.argv)
