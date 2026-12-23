"""Typesetting for titles, in Chinese and English, from the same call.

HarfBuzz shapes each run, so kerning pairs and Chinese punctuation follow
the fonts. Skia turns the glyphs into outlines. Every glyph keeps its own
path and position, because titles animate letter by letter.
"""

from dataclasses import dataclass
from functools import lru_cache
from pathlib import Path
import os
import re

import numpy as np
import skia
import uharfbuzz as hb
from fontTools.ttLib import TTFont
from fontTools.varLib import instancer

ROOT = Path(__file__).resolve().parents[1]
FONTS = ROOT / "assets" / "fonts"
CJK = re.compile(r"[\u2e80-\u9fff\uf900-\ufaff\uff00-\uffef\u3000-\u303f]")


def source(family):
    """The bundled font, or the Windows copy while the wording still moves.
    `film/subset.py` bundles just the Chinese characters the film uses."""
    path = FONTS / f"{family}.ttf"
    return path if path.exists() else Path("C:/Windows/Fonts/NotoSansSC-VF.ttf")


@lru_cache(None)
def face(family, weight):
    """A static instance at one weight, cached on disk after the first use."""
    cache = ROOT / ".cache" / "fonts" / f"{family}-{weight}.ttf"
    if not cache.exists():
        cache.parent.mkdir(parents=True, exist_ok=True)
        font = TTFont(source(family))
        axes = {a.axisTag for a in font["fvar"].axes}
        where = {"wght": weight}
        if "opsz" in axes:
            where["opsz"] = 32
        instancer.instantiateVariableFont(font, where, inplace=True)
        # Another process must never see half a font.
        draft = cache.with_suffix(f".{os.getpid()}")
        font.save(draft)
        os.replace(draft, cache)
    # Load from the file on both sides. Skia would otherwise keep a pointer
    # into a Python buffer that is gone by the time the first glyph draws.
    shaper = hb.Font(hb.Face(hb.Blob.from_file_path(str(cache))))
    return shaper, skia.Typeface.MakeFromFile(str(cache))


@dataclass
class Glyph:
    path: skia.Path  # at the final size, relative to its own origin
    x: float
    y: float
    advance: float
    index: int  # position of the source character
    text: str


@dataclass
class Line:
    glyphs: list
    width: float
    size: float

    def path(self):
        whole = skia.Path()
        for g in self.glyphs:
            whole.addPath(g.path, g.x, g.y)
        return whole


def runs(text):
    out = []
    for i, c in enumerate(text):
        han = bool(CJK.match(c))
        if out and (out[-1][0] == han or c == " "):
            out[-1][1] += c
        else:
            out.append([han, c, i])
    return out


def line(text, size, weight=600, tracking=None, latin="Inter", han="NotoSansSC", gap=0.12):
    """Shape one line. `tracking` is in thousandths of an em for Latin text,
    where large sizes want to sit tighter. Chinese keeps its square rhythm."""
    glyphs, x = [], 0.0
    parts = runs(text)
    for k, (is_han, part, start) in enumerate(parts):
        family = han if is_han else latin
        font, typeface = face(family, weight if not is_han else max(300, weight - 50))
        upem = font.face.upem
        buf = hb.Buffer()
        buf.add_str(part)
        buf.guess_segment_properties()
        hb.shape(font, buf, {"kern": True, "liga": True, "palt": False})
        k_em = size / upem
        sk = skia.Font(typeface, size)
        sk.setHinting(skia.FontHinting.kNone)
        sk.setSubpixel(True)
        extra = (0 if is_han else (-22 if tracking is None else tracking)) / 1000 * size
        if k and part[0] != " " and not parts[k - 1][1].endswith(" "):
            x += gap * size
        for info, pos in zip(buf.glyph_infos, buf.glyph_positions):
            path = sk.getPath(info.codepoint) or skia.Path()
            glyphs.append(Glyph(path, x + pos.x_offset * k_em, -pos.y_offset * k_em,
                                pos.x_advance * k_em + extra, start + info.cluster, part[info.cluster]))
            x += pos.x_advance * k_em + extra
    return Line(glyphs, x, size)


def canvas(width, height, scale=1.0, clear=0):
    surface = skia.Surface(round(width * scale), round(height * scale))
    c = surface.getCanvas()
    c.clear(clear)
    c.scale(scale, scale)
    return surface, c


def pixels(surface):
    """Premultiplied RGBA, float, row 0 at the top."""
    a = surface.makeImageSnapshot().toarray(colorType=skia.kRGBA_8888_ColorType, alphaType=skia.kPremul_AlphaType)
    return a.astype(np.float32) / 255


def outlines(line):
    """Glyphs as closed cubic contours, for solids that stand on a stage.

    Each contour is a list of [point, handle before, handle after]. The y
    axis points up. Overlapping strokes are merged first, because a curve
    with a self-overlap would come out of a bevel as a hole.
    """
    result = []
    for g in line.glyphs:
        path = skia.Simplify(g.path)
        contours, points = [], []
        for verb, p in path:
            p = [(q.x(), -q.y()) for q in p]
            if verb == skia.Path.kMove_Verb:
                points = [[p[0], p[0], p[0]]]
            elif verb == skia.Path.kLine_Verb:
                a, b = np.array(p[0]), np.array(p[1])
                points[-1][2] = tuple(a + (b - a) / 3)
                points.append([p[1], tuple(b + (a - b) / 3), p[1]])
            elif verb in (skia.Path.kQuad_Verb, skia.Path.kConic_Verb):
                a, c, b = map(np.array, p)
                points[-1][2] = tuple(a + (c - a) * 2 / 3)
                points.append([p[2], tuple(b + (c - b) * 2 / 3), p[2]])
            elif verb == skia.Path.kCubic_Verb:
                points[-1][2] = p[1]
                points.append([p[3], p[2], p[3]])
            elif verb == skia.Path.kClose_Verb and points:
                first, last = points[0], points[-1]
                if np.hypot(first[0][0] - last[0][0], first[0][1] - last[0][1]) < 1e-4 and len(points) > 1:
                    first[1] = last[1]
                    points.pop()
                else:
                    a, b = np.array(last[0]), np.array(first[0])
                    last[2], first[1] = tuple(a + (b - a) / 3), tuple(b + (a - b) / 3)
                contours.append(points)
                points = []
        result.append(dict(text=g.text, x=g.x, y=-g.y, advance=g.advance, contours=contours))
    return result
