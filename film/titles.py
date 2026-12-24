"""Titles, set on a page of 1920 by 1080 and drawn at any resolution.

A title arrives letter by letter, out of focus and a little low, and leaves
all at once. The words in braces carry the sweep of color that runs through
the whole film. Everything is a function of the frame number, so frames can
be drawn in any order.
"""

from dataclasses import dataclass, replace
from functools import lru_cache
import json
from pathlib import Path

import numpy as np
import skia

import ease
import palette
import tone
import typeset
from prep.ask import SPEECH
from prep.tour import TOUR, visits
from words import ROLES, WORDS

ROOT = Path(__file__).resolve().parents[1]
INK, LIGHT = 0xFF0E1016, 0xFFFAFBFF


@dataclass(frozen=True)
class Title:
    key: str
    first: int  # frame of the shot on which the first letter moves
    last: int  # frame on which it starts to leave
    y: float = 172  # middle of the first line
    x: float = 960
    size: float = 78
    align: str = "center"
    ink: int = INK
    weight: int = 640
    accent: str = "sweep"
    alpha: float = 1.0
    fit: float = 1440  # shrink the type when a line would run wider


TITLES = {
    "see": [Title("see.speed", 62, 214), Title("see.names", 246, 414), Title("see.note", 100, 214, y=1051, size=20, weight=450, alpha=0.62)],
    "paint": [Title("paint", 118, 230)],
    "ask": [Title("ask.key", 2, 62, ink=LIGHT), Title("ask.say", 92, 330, ink=LIGHT)],
    "prism": [Title("prism", 34, 132, x=150, y=900, align="left", ink=LIGHT, accent="crew")],
    # First the stop itself, then the words for it, on the first piano chord.
    "esc": [Title("esc.keys", 76, 194, ink=LIGHT), Title("esc.you", 210, 350, ink=LIGHT)],
    "craft": [Title("craft.asm", 26, 172, ink=LIGHT), Title("craft.file", 232, 352, y=930, ink=LIGHT), Title("craft.size", 256, 352, y=1012, size=27, weight=450, ink=LIGHT, alpha=0.66)],
    "agents": [Title("agents", 132, 400, x=150, y=462, size=88, align="left", fit=680)],
}


def hexes(colors, light):
    """Scene colors as display colors, deep enough to read on paper."""
    out = []
    for c in colors:
        c = np.array(c, float)
        c = c * 0.78 if not light else 0.10 + 0.90 * c
        r, g, b = (tone.encode(c) * 255 + 0.5).astype(int)
        out.append(skia.Color(int(r), int(g), int(b)))
    return out


def sweep(kind, x0, x1, light):
    if kind == "crew":
        colors, at = hexes(palette.AGENTS, light), None
    else:
        stops = palette.STOPS if light else [(0.0, (0.0, 0.36, 1.0)), (0.5, (0.36, 0.16, 1.0)), (1.0, (0.98, 0.16, 0.52))]
        colors, at = hexes([c for _, c in stops], light), [s for s, _ in stops]
    return skia.GradientShader.MakeLinear([(x0, 0), (x1, 0)], colors, at)


@lru_cache(None)
def layout(text, size, weight):
    """Lines of glyphs, each with a flag for the words in braces."""
    rows = []
    for row in text.split("\n"):
        plain, marked = "", []
        inside = False
        for c in row:
            if c in "{}":
                inside = c == "{"
            else:
                plain += c
                marked.append(inside)
        line = typeset.line(plain, size, weight)
        han = typeset.CJK.match(plain[-1])
        # A full stop in Chinese sits in the left of its box. Hang the rest.
        rows.append((line, [marked[g.index] for g in line.glyphs], line.width - (0.46 * size if han else 0)))
    return rows


def draw_title(canvas, t, lang, frame):
    text = WORDS[lang][t.key]
    rows = layout(text, t.size, t.weight)
    widest = max(r[2] for r in rows)
    if widest > t.fit:
        t = replace(t, size=t.size * t.fit / widest)
        rows = layout(text, t.size, t.weight)
    count = sum(len(r[0].glyphs) for r in rows)
    out = ease.ramp(frame, t.last, t.last + 15)
    if frame < t.first or out >= 1:
        return
    lag = min(1.5, 22 / count)
    small = t.size < 40
    grow = 1 + 0.016 * ease.ramp(frame, t.first, max(t.last, t.first + 120)) * (not small)
    light = t.ink == LIGHT
    k = 0
    for r, (line, marked, width) in enumerate(rows):
        x = t.x - (width / 2 if t.align == "center" else 0)
        base = t.y + 0.36 * t.size + r * 1.24 * t.size
        # The sweep spans the marked words, wherever they stand.
        hot = [g for g, m in zip(line.glyphs, marked) if m]
        shader = sweep(t.accent, x + hot[0].x, x + hot[-1].x + hot[-1].advance, light) if hot else None
        for g, m in zip(line.glyphs, marked):
            u = float(ease.ramp(frame, t.first + lag * k, t.first + lag * k + (26 if not small else 18)))
            k += 1
            if u <= 0:
                continue
            into = float(ease.out(u, 3.4))
            alpha = float(ease.smooth(np.clip(u * 1.5, 0, 1))) * float(1 - ease.smooth(out)) * t.alpha
            soft = 0 if small else (0.20 * (1 - into) + 0.13 * float(ease.into(out, 1.6))) * t.size
            rise = (0.42 * (1 - into) - 0.10 * float(ease.into(out, 2))) * t.size * (0.25 if small else 1)
            paint = skia.Paint(AntiAlias=True, Color=t.ink)
            if m and shader:
                paint.setShader(shader)
            paint.setAlphaf(alpha)
            canvas.save()
            canvas.translate(t.x, base)
            canvas.scale(grow, grow)
            canvas.translate(x - t.x, 0)
            if soft > 0.4:
                paint.setMaskFilter(skia.MaskFilter.MakeBlur(skia.kNormal_BlurStyle, soft))
            canvas.translate(0, rise)
            if m and shader:
                # The gradient is laid out on the page, not on each letter.
                path = skia.Path(g.path)
                path.offset(g.x + x, g.y)
                canvas.translate(-x, 0)
                canvas.drawPath(path, paint)
            else:
                canvas.translate(g.x, g.y)
                canvas.drawPath(g.path, paint)
            canvas.restore()


# --- the names of things ------------------------------------------------------


@lru_cache(None)
def tags(lang):
    """Labels of the exploded interface: text, start frame, path on screen."""
    parts = {p["id"]: p for p in json.loads((ROOT / ".cache" / "art" / f"see-{lang}" / "parts.json").read_text("utf-8"))}
    track = np.load(ROOT / ".cache" / "cue" / f"anchors-see-{lang}.npz")
    when = visits()
    return [(ROLES[lang][parts[k]["role"]], parts[k]["name"], when[k], track[k]) for k in TOUR]


OFFSET = {"head": (-20, -62), "nav1": (-60, -58), "field": (18, -54), "chart": (30, -46), "volume": (34, 40), "live": (40, 4), "check1": (44, -14), "ghost": (-44, -64), "send": (62, -8)}


def draw_tags(canvas, lang, frame):
    for key, (role, name, first, path) in zip(TOUR, tags(lang)):
        on = float(ease.spring(frame, first + 3, 26, 0.62)) * (frame >= first + 3)
        gone = float(ease.smooth(ease.ramp(frame, 412, 426)))
        if on <= 0 or gone >= 1:
            continue
        x, y = path[min(frame, len(path) - 1)] * [1920, 1080]
        dx, dy = OFFSET[key]
        a, b = typeset.line(role, 23, 480, tracking=0), typeset.line(name, 26, 640, tracking=-6)
        w, h = a.width + b.width + 52, 52
        alpha = min(1.0, on * 1.4) * (1 - gone)
        cx, cy = x + dx, y + dy
        left = cx - 14 if dx >= 0 else cx - w + 14
        wire = skia.Paint(AntiAlias=True, Color=0xFF2F6BFF, Style=skia.Paint.kStroke_Style, StrokeWidth=1.6)
        wire.setAlphaf(0.75 * alpha)
        reach = min(1.0, on)
        canvas.drawLine(x, y, x + dx * reach, y + dy * reach, wire)
        dot = skia.Paint(AntiAlias=True, Color=0xFF2F6BFF)
        dot.setAlphaf(alpha)
        canvas.drawCircle(x, y, 3.6, dot)
        canvas.save()
        canvas.translate(cx, cy)
        canvas.scale(0.6 + 0.4 * on, 0.6 + 0.4 * on)
        canvas.translate(-cx, -cy)
        box = skia.RRect.MakeRectXY(skia.Rect.MakeXYWH(left, cy - h / 2, w, h), 16, 16)
        shade = skia.Paint(AntiAlias=True, Color=skia.Color(40, 52, 110), MaskFilter=skia.MaskFilter.MakeBlur(skia.kNormal_BlurStyle, 11))
        shade.setAlphaf(0.24 * alpha)
        canvas.save()
        canvas.translate(0, 7)
        canvas.drawRRect(box, shade)
        canvas.restore()
        plate = skia.Paint(AntiAlias=True, Color=0xFFFFFFFF)
        plate.setAlphaf(0.97 * alpha)
        canvas.drawRRect(box, plate)
        for line, px, color in ((a, left + 20, 0xFF2F6BFF), (b, left + 32 + a.width, INK)):
            ink = skia.Paint(AntiAlias=True, Color=color)
            ink.setAlphaf(alpha)
            canvas.save()
            canvas.translate(px, cy + 0.36 * line.size)
            canvas.drawPath(line.path(), ink)
            canvas.restore()
        canvas.restore()


# --- what is being said ---------------------------------------------------------


def draw_speech(canvas, lang, frame, y=744, size=52):
    """The sentence appears as it is spoken, then rises into the bar."""
    line, _, width = layout(WORDS[lang]["ask.voice"], size, 540)[0]
    away = float(ease.into(ease.ramp(frame, 350, 368), 2.2))
    if away >= 1:
        return
    steps = SPEECH[lang]
    for g in line.glyphs:
        said = next((f for f, _, n in steps if g.index < n), steps[-1][0])
        u = float(ease.ramp(frame, said - 2, said + 16))
        if u <= 0:
            continue
        into = float(ease.out(u, 3))
        paint = skia.Paint(AntiAlias=True, Color=LIGHT)
        paint.setAlphaf(float(ease.smooth(min(1, u * 1.6))) * (1 - away))
        soft = 0.13 * size * (1 - into) + 5 * away
        if soft > 0.4:
            paint.setMaskFilter(skia.MaskFilter.MakeBlur(skia.kNormal_BlurStyle, soft))
        canvas.save()
        canvas.translate(960, y + 0.36 * size - 110 * away)
        canvas.scale(1 - 0.55 * away, 1 - 0.55 * away)
        canvas.translate(g.x - width / 2, g.y + 0.22 * size * (1 - into))
        canvas.drawPath(g.path, paint)
        canvas.restore()


def overlay(shot, lang, frame, width, height):
    """Premultiplied RGBA bytes for one frame, or None when nothing is written."""
    busy = [t for t in TITLES.get(shot, []) if t.first <= frame < t.last + 15]
    talk = shot == "ask" and 150 <= frame < 368
    named = shot == "see" and 250 <= frame < 426
    if not (busy or talk or named):
        return None
    surface, canvas = typeset.canvas(width, height)
    canvas.scale(width / 1920, height / 1080)
    if named:
        draw_tags(canvas, lang, frame)
    for t in busy:
        draw_title(canvas, t, lang, frame)
    if talk:
        draw_speech(canvas, lang, frame)
    return typeset.pixels(surface)


def warm(lang, shots):
    """Prepare every font once, before many processes ask for them."""
    for shot in shots:
        for t in TITLES.get(shot, []):
            overlay(shot, lang, t.last - 1, 192, 108)
