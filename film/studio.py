"""Cameras and compositing shared by the shots before the screen wall.

Every stroke, text line, cursor and click lives in the same coordinate
system as its target. The zoom and camera tilt can therefore be refined
after animation without moving the point of contact. At 4K every unit
in the layout has two physical pixels in the lettering and graphic art.
"""
import math
from functools import lru_cache

import moderngl as gl
import numpy as np
from PIL import Image, ImageColor

from engine import source, texture
from lettering import Art
from geometry import ease, ramp


def mix(a, b, v):
    return a * (1-v) + b*v


def move(t, keys, soft=True):
    """Ease between stops. Each key may carry one or several positions."""
    if t <= keys[0][0]:
        return tuple(keys[0][1:])
    for a, b in zip(keys, keys[1:]):
        if t <= b[0]:
            v = (ease if soft else ramp)(t, a[0], b[0])
            return tuple(mix(x, y, v) for x, y in zip(a[1:], b[1:]))
    return tuple(keys[-1][1:])


@lru_cache(None)
def tint(hex_color):
    return tuple((n/255)**2.18 for n in ImageColor.getrgb(hex_color)[:3])


def typeset(line, size, weight=520, face=None, track=0):
    """Crop a line to optical bounds. Position the ink, not a font box."""
    card = Art(max(80, len(line)*(size+abs(track)+2)*1.14), 1.85*size)
    card.text(3, .88*size, line, size, "white", weight, face, track=track)
    bounds = card.im.getbbox()
    if not bounds:
        raise ValueError(line)
    return card.im.crop(bounds)


class Studio:
    def __init__(self, stage):
        self.stage = stage
        ctx = self.ctx = stage.ctx
        self.panes = ctx.program(vertex_shader=source("layer.vert"),
                                 fragment_shader=source("layer.frag"))
        self.room = ctx.program(vertex_shader=source("full.vert"),
                                fragment_shader=source("room.frag"))
        self.vao = ctx.vertex_array(self.panes, [])
        self.plane = ctx.vertex_array(self.room, [])
        self.panes["plate"] = 0
        self.frames = {"github": stage.github}
        self.white = texture(ctx, np.full((2, 2, 3), 255, np.uint8))
        self.time = 0.

    def register(self, key, data):
        if isinstance(data, Art):
            data = data.im
        if isinstance(data, Image.Image):
            data = data.convert("RGBA" if "A" in data.mode else "RGB")
        self.frames[key] = texture(self.ctx, np.asarray(data))

    def setup(self, t, daylight=0.):
        self.time = t
        self.stage.raw_frame.use()
        self.ctx.enable_only(gl.NOTHING)
        self.room["day"] = float(daylight)
        self.room["t"] = t
        self.plane.render(gl.TRIANGLES, vertices=3)
        self.ctx.enable_only(gl.BLEND)
        self.ctx.blend_func = gl.ONE, gl.ONE_MINUS_SRC_ALPHA
        self.camera()

    def camera(self, x=960., y=540., zoom=1., yaw=0., pitch=0., roll=0., lens=2850.):
        self.panes["camera"] = x, y, zoom, lens
        self.panes["angles"] = yaw, pitch, roll

    def sprite(self, key, x, y, w=None, h=None, *, color="#ffffff", alpha=1.,
               depth=0., radius=0., shadow=0., shine=0., roll=0., wipe=1.,
               crop=(0., 0., 1., 1.), kind=1, arrow=None):
        if alpha < .0002 or wipe <= 0.:
            return
        tex = self.frames[key] if key is not None else self.white
        if w is None:
            w = tex.width / 2.
        if h is None:
            h = w * tex.height / tex.width
        if min(w, h) < .08:
            return
        p = self.panes
        tex.use(0)
        p["kind"] = kind
        p["rect"] = x, y, w, h
        p["pose"] = depth, roll, 0. if arrow else 2.8*shadow+2.5, 0.
        p["paint"] = (*tint(color), min(1., alpha))
        p["surface"] = min(w*.5, h*.5, radius), shadow, shine, wipe
        p["view"] = crop
        p["fx"] = arrow or (self.time, 0., 1.)
        self.vao.render(gl.TRIANGLE_STRIP, vertices=4)

    def rect(self, x, y, w, h, color, **kwargs):
        self.sprite(None, x, y, w, h, color=color, kind=0, **kwargs)

    def type(self, line, x, y, size, color="#ffffff", weight=520, anchor="c",
             face=None, track=0., scale=1., **kwargs):
        # One cached, white coverage texture per line. Colour, position,
        # zoom and type-on reveal are per-frame shader parameters.
        key = (line, size, weight, face, track)
        if key not in self.frames:
            self.register(key, typeset(line, size, weight, face, track))
        w = self.frames[key].width*.5*scale
        x += {"l": .5, "c": 0., "r": -.5}[anchor]*w
        self.sprite(key, x, y, w, color=color, **kwargs)
        return w

    def cursor(self, x, y, k=2., color=None, *, alpha=1., hit=1., roll=0., depth=0.):
        # The press ring expands and the glass briefly sinks at the same
        # time. A negative hit means the pointer is still approaching.
        phase = min(1., max(0., hit / .39)) if hit >= 0. else 1.
        k *= 1.-.15*math.exp(-((hit-.041)/.044)**2)
        self.sprite(None, x, y, 96*k, 96*k, color=color or "#ffffff",
                    alpha=alpha, depth=depth, roll=roll, kind=2,
                    arrow=(self.time+x*.0008, 1. if color else 0., 1.-(1.-phase)**2))

    def finish(self):
        # Keep the same linear-light to display transform as the wall.
        # Bind the lenses even when idle so the last GitHub pixel can
        # cut exactly into the first screen in the following 3-D shot.
        self.ctx.disable(gl.BLEND)
        st = self.stage
        st.final.use()
        st.raw.filter = (gl.LINEAR, gl.LINEAR)
        st.raw.use(0)
        st.name.use(1)
        st.finish["mode"] = 0
        st.finish["t"] = self.time
        st.finish["unit"] = .01
        st.quad.render(gl.TRIANGLES, vertices=3)
