"""Optical stage, bilingual typesetting and the lossless native image reader.

All staging coordinates are 1920 by 1080 points. Only the final canvas knows
the pixel size. Outlines, glyphs, keylines and annotations remain vectors on
4K prints. The camera samples the native product plates at their own DPI.
"""
from functools import lru_cache
from math import cos, sin, pi
from pathlib import Path
import json
import re
import zlib

import numpy as np
from PIL import Image
import skia as sk

from course import ASSETS

PAPER, INK, DIM = 0xffffff, 0x091c45, 0x40577c
BLUE, TEAL, VIOLET = 0x1d57d8, 0x007d91, 0x6636cc
R = sk.Rect.MakeXYWH
SAMPLE = sk.SamplingOptions(sk.FilterMode.kLinear)
SHARP = sk.SamplingOptions(sk.CubicResampler.Mitchell())
LINE = sk.Paint.kStroke_Style
AA = sk.Paint
NATIVE = ASSETS / "native"


def clamp(t):
    return min(1., max(0., t))


def ease(t):
    a = clamp(t)
    return a * a * a * (10. + a * (-15. + a * 6.))


def step(a, b, t):
    return ease((t - a) / (b - a)) if a != b else float(t >= b)


def lerp(a, b, t):
    return a + (b - a) * t


def color(rgb, alpha=1.):
    return int(rgb) | (round(clamp(alpha) * 255) << 24)


def paint(rgb=INK, a=1., stroke=0., blur=0., shader=None):
    p = sk.Paint(Color=color(rgb, a), AntiAlias=True)
    if stroke:
        p.setStyle(LINE)
        p.setStrokeWidth(stroke)
        p.setStrokeCap(sk.Paint.kRound_Cap)
        p.setStrokeJoin(sk.Paint.kRound_Join)
    if blur > 0.01:
        p.setMaskFilter(sk.MaskFilter.MakeBlur(sk.BlurStyle.kNormal_BlurStyle, blur))
    if shader is not None:
        p.setShader(shader)
    return p


def grad(start, end, stops, positions=None):
    return sk.GradientShader.MakeLinear([start, end], [color(*s) if isinstance(s, tuple)
                                        else color(s) for s in stops], positions)


def box(c, x, y, w, h, radius, *args, **opts):
    c.drawRoundRect(R(x, y, w, h), radius, radius, paint(*args, **opts))


def gloss(c, x, y, w, h, radius, opacity=1., raised=True, warm=False):
    """A curved double rim. Inner highlights oppose the broad soft shadow."""
    a = opacity
    if raised:
        box(c, x+2, y+19, w, h, radius, 0x445888, .125*a, blur=26)
        box(c, x, y+5, w, h, radius, 0x355082, .08*a, blur=5)
    mid = 0xfaf2ff if warm else 0xebf5ff
    surface = grad((x, y), (x+w*.48, y+h), [(0xffffff, .87), (mid,.68), (0xffffff,.78)])
    box(c, x, y, w, h, radius, PAPER, a, shader=surface)
    top = grad((x, y), (x+w*.3, y+h), [PAPER, (PAPER,.85), (0x94c2f5,.5), (PAPER,.85)])
    box(c, x, y, w, h, radius, PAPER, a, stroke=2.2, shader=top)
    inner = grad((x, y), (x, y+h), [(PAPER,.9), (PAPER,.2), (0x868de4,.35), (0x72c5fd,.35)])
    box(c, x+2.5, y+2.5, w-5, h-5, radius-2, PAPER, .62*a, stroke=2., shader=inner)


@lru_cache(32)
def face(cjk, weight):
    f = sk.Typeface.MakeFromFile(str(ASSETS / "fonts" / ("NotoSansSC.ttf" if cjk else "Inter.ttf")))
    vp = sk.FontArguments.VariationPosition
    tag = int.from_bytes(b"wght", "big")
    axis = vp(vp.Coordinates([vp.Coordinate(tag, weight)]))
    return f.makeClone(sk.FontArguments().setVariationDesignPosition(axis))


@lru_cache(512)
def font(cjk, weight, size):
    f = sk.Font(face(cjk, weight), size)
    f.setSubpixel(True)
    f.setLinearMetrics(True)
    f.setHinting(sk.FontHinting.kNone)
    f.setEdging(sk.Font.Edging.kAntiAlias)
    return f


@lru_cache(4096)
def runs(s, size, weight):
    """Use the same two OFL typefaces on every OS, including punctuation."""
    parts = re.findall(r"[\x20-\x7e\u00a0-\u00ff\u2000-\u206f\u2190-\u21ff]+|[^\x20-\x7e\u00a0-\u00ff\u2000-\u206f\u2190-\u21ff]+", s)
    items, x = [], 0.
    last = None
    for part in parts:
        cjk = any(ord(t) >= 0x3000 for t in part)
        f = font(cjk, weight, size)
        if any(not v for v in f.textToGlyphs(part)):
            f = font(not cjk, weight, size)
            if any(not v for v in f.textToGlyphs(part)):
                raise ValueError("Missing font character: " + part)
        if last and not last[-1].isspace() and not part[0].isspace() and (
                last[-1].isalnum() and part[0].isalnum()):
            x += .15 * size
        items.append((part, f, x))
        x += f.measureText(part)
        last = part
    return items, x


def width(s, size, weight=530):
    return runs(s, round(size, 3), weight)[1]


def label(c, s, x, y, size, weight=530, rgb=INK, opacity=1., align=0., cap=0., shader=None):
    if opacity <= 0. or not s:
        return 0.
    items, w = runs(s, round(size, 3), weight)
    if cap and w > cap:
        items, w = runs(s, round(size * cap / w, 3), weight)
    p = paint(rgb, opacity, shader=shader)
    for part, f, dx in items:
        c.drawString(part, x - align * w + dx, y, f, p)
    return w


@lru_cache(5)
def photo(stem):
    # Read optical source prints from this project only.
    data = sk.Data.MakeFromFileName(str(ASSETS / (stem + ".webp")))
    return sk.Image.MakeFromEncoded(data).makeRasterImage()


@lru_cache(1)
def info():
    return json.loads((NATIVE / "frames.json").read_text(encoding="utf-8"))


def bitmap(arr):
    return sk.Image.fromarray(arr, colorType=sk.ColorType.kRGBA_8888_ColorType,
                              alphaType=sk.AlphaType.kPremul_AlphaType, copy=True)


@lru_cache(5)
def base_pixels(key):
    parent = info()["frames"][key]["parent"]
    data = np.asarray(Image.open(NATIVE / (key + ".png")))
    return data ^ base_pixels(parent) if parent else data


@lru_cache(12)
def plate(key):
    entry = info()["frames"][key]
    px = np.asarray(Image.open(NATIVE / (key + ".png")))
    if entry["parent"]:
        px = px ^ base_pixels(entry["parent"])
    return bitmap(px)


@lru_cache(1)
def pens():
    pixels = np.frombuffer(zlib.decompress((NATIVE / "cursor.rgba.z").read_bytes()), np.uint8)
    return [bitmap(pic) for pic in pixels.reshape(181, 148, 136, 4)]


def pointer(c, x, y, sec, scale=1., pressure=0., opacity=1.):
    """Play the native glint continuously in both directions at the seam."""
    if opacity <= 0:
        return
    idx = 180 - abs(180 - (round(sec * 30) % 360))
    k = .25 * scale * (1 - .075 * pressure)
    c.drawImageRect(pens()[idx], R(x-32*k, y-18*k, 136*k, 148*k), SAMPLE,
                    paint(PAPER, opacity))


def backdrop(c, sec, stem="desk", zoom=1.065, x=.52, y=.47, wash=.24):
    im = photo(stem)
    a, b = (zoom-1.) * 1920, (zoom-1.) * 1080
    dx = -a * (x + .14 * sin(.168 * sec))
    dy = -b * (y + .12 * cos(.225 * sec))
    c.drawImageRect(im, R(dx, dy, 1920+a, 1080+b), SAMPLE)
    if wash:
        c.drawPaint(paint(0xf8faff, wash))


def stroke_title(c, x, y, w, h, t, alpha=1.):
    """An angular shard of the launch print, refracted through the index."""
    r = h*.46
    path = sk.RRect.MakeRectXY(R(x,y,w,h), r,r)
    c.save()
    c.clipRRect(path, True)
    k = 1450
    c.drawImageRect(photo("desk"), R(x-k*(.32+.15*sin(.45*t)),y-k*.261,k,k*.5625), SAMPLE)
    c.drawPaint(paint(BLUE,.26*alpha))
    c.restore()
    c.drawRRect(path,paint(PAPER,.87*alpha,1.4))


def paper(width_px):
    h = width_px * 9 // 16
    surface = sk.Surface(width_px, h)
    c = surface.getCanvas()
    c.scale(width_px/1920, width_px/1920)
    return surface, c
