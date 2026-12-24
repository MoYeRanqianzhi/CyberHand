"""Ten hands in one office: the set for `swarm`, `esc` and `done`.

Everything here moves on working time, which film/prep/crew.py maps from
film time. When that clock stops, so do hands in midair, rings on the glass
and the currents inside every pointer.
"""

from types import SimpleNamespace

from kit import *
import pearl
from desk import card
from prep import crew

THICK = 0.72
CENTER = (0.0, 0.0, 4.0)  # where everything comes together
SCALE = 1.5
PAPER, BLUSH, HAZE = (0.46, 0.53, 0.86), (0.74, 0.50, 0.80), (0.70, 0.75, 0.96)
DIM = dict(paper=(0.10, 0.13, 0.42), blush=(0.20, 0.10, 0.42), haze=(0.016, 0.022, 0.085))


def mix(a, b, x):
    """Blend two colors, or a color and a curve, along a curve."""
    x = np.asarray(x, float)
    return tuple(a) if x.ndim == 0 and x == 0 else np.asarray(a) * (1 - x[:, None]) + np.asarray(b) * x[:, None]


def ink(i):
    """The product's own badge color, deep enough to carry white type."""
    return srgb(palette._CODES[i])


class Office:
    def __init__(self, stage, mood=0.0, rings=(), lights=(), pack=None, merge=None):
        """`mood` runs from 0, a bright afternoon, to 1, held breath.

        `pack` and `merge` are frame ranges in which the windows and then the
        hands leave their places and meet at the center of the floor.
        """
        self.stage, self.tau = stage, crew.clock(stage.name, stage.t)
        self.t, n = stage.t, len(stage.t)
        self.pack, self.merge = pack, merge
        self.cue = stage.words("office")
        self.mood = np.broadcast_to(np.asarray(mood, float), n)
        moody = np.ptp(self.mood) > 0
        dim = lambda a, b: a * (1 - self.mood) + b * self.mood if moody else a
        shade = lambda a, b: mix(a, b, self.mood) if moody else a
        self.haze = shade(HAZE, DIM["haze"])
        pearl.set_up(stage, dim(0.50, 0.085), dim(2.55, 0.46), self.haze, color=shade((1.0, 0.985, 0.965), (0.30, 0.44, 1.0)))
        self._windows()
        self._agents()
        self.floor = pearl.floor(stage, rings=rings, lights=lights, fade=(46, 150), spec=0.12, paper=shade(PAPER, DIM["paper"]), blush=shade(BLUSH, DIM["blush"]), backdrop=self.haze)

    # --- windows ----------------------------------------------------------

    def _windows(self):
        self.window, self.dip = {}, {}
        art = CACHE / "art" / f"office-{self.stage.lang}-{self.stage.name}"
        for name, (w, h) in crew.WINDOWS.items():
            x, y, z = crew.PLACES[name]
            w, h = w * UNIT, h * UNIT
            me = slab(f"Window.{name}", w, h, THICK, 1.35, bevel=0.10, steps=8, segments=24)
            ob = add(f"Window.{name}", me, mat=card(f"Window.{name}", art / name / "0000.jpg", sequence=self.stage.length, rough=0.46, shade=0.95, gloss=0.06))
            # Every press gives the window a nudge: down, and toward the hand.
            sink, tilt = np.zeros(len(self.tau)), np.zeros((len(self.tau), 2))
            for win, _, f, px, py, _, _ in crew.ACTS:
                if win == name:
                    s = np.maximum(self.tau - f, 0)
                    knock = np.exp(-s / 9) * np.sin(s * 0.36)
                    sink -= 0.26 * knock
                    tilt += knock[:, None] * np.radians(1.5) * [(py * UNIT - h / 2) / (h / 2), (px * UNIT - w / 2) / (w / 2)]
            hover = 0.12 * ease.drift(self.tau, 500 + len(self.window), 260)
            at = np.column_stack([0 * sink + x, 0 * sink + y, z + THICK / 2 + sink + hover])
            q = mul(quat("x", tilt[:, 0]), quat("y", tilt[:, 1]))
            self.window[name], self.dip[name] = ob, at[:, 2] + THICK / 2
            if self.pack is None:
                pose(ob, at, q)
                continue
            # Off the desk one after another, turning as they fall inward.
            first, last = self.pack
            order = ["poster", "mail", "slides", "dates", "sheet", "plan"].index(name)
            go = first + (last - first) * 0.09 * order
            s = ease.bezier(ease.ramp(self.t, go, go + (last - first) * 0.55), 0.55, 0.0, 0.30, 1.0)
            at = at * (1 - s[:, None]) + np.array(CENTER) * s[:, None] + np.outer(np.sin(np.pi * s), [0, 0, 9.0])
            spin = np.sign(x if abs(x) > 5 else y) * np.radians(70) * s
            size = np.maximum(1 - s**1.7, 1e-3)
            pose(ob, at, mul(quat("z", spin), quat("x", -np.radians(24) * np.sin(np.pi * s) * np.sign(y)), q), size)
            hide(ob, s < 0.999)

    def surface(self, name):
        """Height of a window's face, one value a frame."""
        return self.dip[name]

    # --- agents -----------------------------------------------------------

    def _agents(self):
        t, tau = self.t, self.tau
        clock = SimpleNamespace(t=tau)
        for i, color in enumerate(palette.AGENTS):
            at, high, press = crew.journey(i)
            speed = np.gradient(at, crew.FINE, axis=0)
            home = next(w for w, a, *_ in crew.ACTS if a == i)
            face = self.surface(home)
            tip = np.column_stack([crew.sample(at, tau), face + crew.sample(high, tau)])
            v, p = crew.sample(crew.follow(speed, 10), tau), crew.sample(press, tau)
            q = mul(quat("y", np.radians(np.clip(v[:, 0] * 30, -24, 24))), quat("x", np.radians(np.clip(-v[:, 1] * 30, -20, 20))),
                    LEAN, quat("x", np.radians(11 - 15 * p)), quat("y", np.radians(-12)))
            acts = [a for a in crew.ACTS if a[1] == i]
            flash = sum(16 * ease.bell((tau - a[2] - 1) / 4) for a in acts)
            hero = Pointer(clock, f"Agent{i}", solid="agent", hue=color, glow=1.05, flow=1.8, clear=0.30, bead=4 + flash)
            tip = hero.clear(tip, q, face, 0.04, scale=SCALE)
            size, shown, plate = 0 * t + SCALE, t > -99, 0 * t + 1.0
            if self.merge is not None:
                # They fold into one spiral, and the spiral into one point.
                first, last = self.merge
                go = first + 2.0 * ((i * 7) % 10)
                s = ease.bezier(ease.ramp(t, go, last), 0.60, 0.0, 0.45, 1.0)
                rel = tip - CENTER
                arc = 3.6 * s**1.5
                x, y = rel[:, 0] * np.cos(arc) - rel[:, 1] * np.sin(arc), rel[:, 0] * np.sin(arc) + rel[:, 1] * np.cos(arc)
                tip = np.column_stack([x * (1 - s), y * (1 - s), rel[:, 2] * (1 - s) + 8.0 * np.sin(np.pi * np.minimum(s * 1.04, 1))]) + CENTER
                q = mul(quat("z", arc), q)
                size, shown, plate = SCALE * (1 - 0.72 * s**2), t < last, np.maximum(1 - ease.smooth(ease.ramp(t, go - 6, go + 10)), 1e-3)
            hero.move(tip, q, size)
            hero.shell.visible_shadow = False
            for ob in (hero.shell, hero.core, hero.bead) if self.merge is not None else ():
                hide(ob, shown)
            # A little of its light reaches the glass below. The shadow of
            # the pointer takes on its color the way stained glass would.
            lamp = bpy.data.lights.new(f"Pool{i}", "POINT")
            lamp.color, lamp.shadow_soft_size = tuple(np.clip(np.array(color) * 0.92 + 0.04, 0, 1)), 0.8
            bake(lamp, "energy", 62.0 * np.interp(tip[:, 2] - face, [0, 3, 12, 40], [1.0, 1.0, 0.6, 0]) * (1 + 2.2 * self.mood) * shown * plate)
            glow = add(f"Pool{i}", lamp)
            pose(glow, tip + turn(q, (0, -TIP * SCALE, 0)) + [0, 0, -0.55])
            glow.visible_camera = glow.visible_glossy = glow.visible_transmission = False
            lazy = np.column_stack([crew.sample(crew.follow(at), tau), tip[:, 2]])
            self._badge(i, lazy, plate)
            self._ring(i, color, acts, home)

    def _badge(self, i, lazy, size):
        """The name plate that hangs on every cursor, a beat behind it."""
        pack = self.cue["names"][i]
        w, h = pack["width"] + 1.35, 1.72
        root = add(f"Badge{i}", None)
        # Matte, or a softbox that happens to mirror in it wipes out the name.
        plate = add(f"Plate{i}", slab(f"Plate{i}", w, h, 0.26, 0.62, bevel=0.08), root, paint(f"Plate{i}", ink(i), rough=0.6, spec=0.12, emit=0.20))
        white = glow_mat(f"Name{i}", (1.0, 1.0, 1.0), 0.98)
        for k, g in enumerate(pack["glyphs"]):
            if g["contours"]:
                ob = add(f"Name{i}.{k}", letter(f"name{i}.{k}", g["contours"], 0.02, 0.0), root, white)
                ob.location = (g["x"] - pack["width"] / 2, g["y"] - 0.36 * pack["size"], 0.145)
                ob.visible_shadow = False
        pose(root, lazy + [2.55 + w / 2, -3.75, -0.25], scale=size)

    def _ring(self, i, color, acts, home):
        """Each press leaves a ring of its owner's color on the glass."""
        mat, n = material(f"Ring{i}")
        d = n("VectorMath", {"operation": "LENGTH"}, i0=n("TexCoord").outputs["Object"]).outputs["Value"]
        age, x, y = np.full(len(self.tau), 1.0), np.zeros(len(self.tau)), np.zeros(len(self.tau))
        for _, _, f, px, py, _, _ in acts:
            now = self.tau >= f - 3
            sx, sy = crew.spot(home, px, py)
            x[now], y[now] = sx, sy
            age[now] = np.clip((self.tau[now] - f) / 44, 0, 1)
            age[now & (self.tau < f)] = 1
        radius = 0.2 + 3.7 * ease.out(age, 3)
        k = n.math("DIVIDE", n.math("SUBTRACT", d, n.value(radius)), n.value(0.10 + 0.20 * age))
        ring = n.math("POWER", 2.0, n.math("MULTIPLY", n.math("MULTIPLY", k, k), -1.0))
        cover = n.math("MULTIPLY", ring, n.value(np.where(age < 1, 0.9 * (1 - age) ** 1.3, 0)))
        n.surface(n("MixShader", Fac=cover, i1=n("BsdfTransparent"), i2=n("Emission", Color=color, Strength=1.0)))
        r = 4.4
        disc = add(f"Ring{i}", mesh(f"Ring{i}", [(-r, -r, 0), (r, -r, 0), (r, r, 0), (-r, r, 0)], [(0, 1, 2, 3)]), mat=mat)
        disc.visible_shadow = disc.visible_diffuse = disc.visible_glossy = False
        pose(disc, np.column_stack([x, y, self.surface(home) + 0.03]))
        hide(disc, age < 1)
