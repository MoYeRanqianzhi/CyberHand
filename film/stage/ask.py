"""Two keys go down and a drop of glass comes up. It listens, then acts.

The bar has the layout of the real one in crates/harness/src/placement.rs:
352 by 64 pixels, controls 33 pixels from the ends, a 17 pixel button.
"""

from types import SimpleNamespace

from kit import *
import dusk
from keys import ink, keycap, legend, stroke
import prism

ALT, X = 24, 30
RISE = 36
OPEN = 62
SEND = 360
MELT = 374
HERO = 388
PX = 0.07  # the bar on stage, in units per logical pixel


def clip_bar(stage, ends):
    """The bar's mesh with a shape key that brings both round ends together."""
    me = load("pill").copy()
    ob = add("Bar", me)
    ob.shape_key_add(name="Basis")
    key = ob.shape_key_add(name="Drop")
    co = np.empty(3 * len(me.vertices), np.float32)
    me.vertices.foreach_get("co", co)
    co = co.reshape(-1, 3)
    straight = 14.4
    co[:, 0] -= np.clip(co[:, 0], -straight, straight)
    key.data.foreach_set("co", co.ravel())
    me.free_normals_split() if hasattr(me, "free_normals_split") else None
    bake(me.shape_keys, 'key_blocks["Drop"].value', 1 - ends)
    return ob


def build(stage):
    t = stage.t
    stage.close = range(stage.length)
    night = ease.swing(ease.ramp(t, HERO, stage.length - 14))
    evening = (0.24 + 0.76 * ease.out(ease.ramp(t, X, X + 60), 2)) * (1 - night)
    # While it gets dark, the lamps of the next shot come up in the glass.
    dark = ease.smooth(ease.ramp(t, HERO + 6, stage.length - 12))
    dusk.set_up(stage, evening, then=("night", prism.NIGHT, dark))
    cue = stage.words("ask")

    area("Lamp", (16, 5), 1500, (-6, -20, 22), (0, -6, 0), (0.80, 0.86, 1.0)).data.cycles.max_bounces = 2
    lamp = bpy.data.objects["Lamp"]
    bake(lamp.data, "energy", 1500 * (1 - night) * np.interp(t, [0, 30, 60], [0.8, 1.0, 0.6]))

    # Two keys, large enough to read as the title of the shot.
    big = 3.1
    shell = paint("Key", (0.80, 0.80, 0.90), rough=0.34, spec=0.35, coat=0.2)
    spots = {"alt": (-4.7, 2.75, ALT), "x": (4.6, 1.74, X)}
    for name, (x, w, at) in spots.items():
        root = add(f"Key.{name}", None, scale=big)
        # The keys go down with the light, before other lamps can touch them.
        pose(root, np.column_stack([0 * t + x, 0 * t - 6.0, -9.0 * ease.swing(ease.ramp(t, HERO + 4, HERO + 58))]))
        cap = add(f"Cap.{name}", keycap(f"cap.{name}", w=w), root, shell)
        held = ease.out(ease.ramp(t, at - 4, at), 2) - ease.spring(t, X + 12, 15, 0.5) * (t >= X + 12)
        pose(cap, np.column_stack([0 * t, 0 * t, 0.10 - 0.38 * held]))
        lit = np.where(t >= at - 1, np.exp(-np.maximum(t - X - 12, 0) / 60), 0)
        legend(cap, name, cue[name], (0, 0, 0.905), ink(stage, f"Ink.{name}", (0.05, 0.045, 0.10), (0.45, 0.62, 1.0), lit))
    plus = glow_mat("Plus", (0.80, 0.78, 1.0), np.interp(t, [0, 16, 60, 110], [0.75, 0.9, 0.9, 0.35]))
    for size in ((1.5, 0.30), (0.30, 1.5)):
        add("Plus", slab(f"plus{size[0]}", *size, 0.16, 0.14, bevel=0.05), mat=plus, loc=(0.55, -6.0, 0.55))

    # The bar floats upright behind the keys, facing the lens.
    home = np.array([0.0, 6.0, 9.2])
    size = np.clip(ease.spring(t, RISE - 2, 80, 0.8) * (t >= RISE - 2), 0, None) * (1 - ease.into(ease.ramp(t, HERO - 4, HERO + 16), 2))
    # The drop swells on top of the key and lets go while the lens falls
    # back. On screen it hardly climbs, so it never crosses the title.
    up = ease.bezier(ease.ramp(t, RISE + 2, RISE + 60), 0.45, 0.0, 0.16, 1.0)[:, None]
    bud = np.column_stack([0 * t + 4.6, 0 * t - 6.0, 3.0 + 32 * PX * size])
    drop = bud * (1 - up) + home * up
    drop[:, 2] += 0.16 * ease.drift(t, 61, 210)
    ends = np.clip(ease.spring(t, OPEN, 36, 0.62) * (t >= OPEN), 0, 1.2) * (1 - ease.bezier(ease.ramp(t, MELT, MELT + 20), 0.5, 0, 0.3, 1))
    kick = 0.05 * ease.bell((t - SEND - 2) / 4)
    group = add("Group")
    face = mul(quat("x", 0 * t + radians(84)), quat("y", np.radians(-7 + 9 * ease.smooth(ease.ramp(t, 60, 420)))), quat("x", np.radians(2.0) * ease.drift(t, 62, 260)))
    pose(group, drop, face, np.maximum(size * (1 - kick), 1e-3) * PX * 10)
    bar = clip_bar(stage, ends)
    bar.parent = group
    mat, n = material("BarGlass")
    n.surface(crystal(n, abbe=22, tint=(0.94, 0.97, 1.0)))
    bar.data.materials.clear()
    bar.data.materials.append(mat)
    hide(bar, (t >= RISE - 2) & (t < HERO + 17))

    # Everything inside fades in from left to right once there is room.
    show = lambda x: ease.smooth(ease.ramp(t, OPEN + 14 + 0.06 * (x + 176), OPEN + 34 + 0.06 * (x + 176))) * (1 - ease.smooth(ease.ramp(t, MELT - 2, MELT + 8)))
    inner = add("Inner", None, group, loc=(0, 0, 0.34))

    def part(name, x, color, strength, me, at=(0, 0, 0), scale=1.0):
        ob = add(name, me, inner, None, loc=(x * UNIT + at[0], at[1], at[2]), scale=scale)
        mat, n = material(name)
        n.surface(n("MixShader", Fac=n.value(show(x)), i1=n("BsdfTransparent"), i2=n("Emission", Color=color, Strength=n.value(strength))))
        me.materials.append(None) if not me.materials else None
        ob.material_slots[0].link = "OBJECT"
        ob.material_slots[0].material = mat
        ob.visible_shadow = False
        return ob

    # The emblem, in the pose the product draws it.
    emblem = add("Emblem", None, inner, loc=(-14.3, 0.05, 0), rot=(0, 0, radians(33)), scale=0.80)
    core = add("EmblemCore", load("core"), emblem, Pointer._core(_Along(stage), "Emblem", None, None, 1.5, 2.0, 0.05), scale=1.12)
    core.visible_shadow = False
    grow = show(-143)
    pose(emblem, scale=np.maximum(0.80 * grow, 1e-3))

    seconds = np.clip((t - 150) // 60, 0, 3)
    seconds = np.where(t > 330, 3, seconds)
    for s, pack in enumerate(cue["clock"][:4]):
        for i, g in enumerate(pack["glyphs"]):
            ob = part(f"Clock{s}{i}", -97, (0.92, 0.97, 1.0), 1.5, letter(f"clock{s}{i}", g["contours"], 0.02, 0.004), at=(g["x"] - pack["width"] / 2, -0.36 * pack["size"], 0))
            hide(ob, seconds == s)

    # Twenty-five bars. The newest sound enters on the right.
    fine, level = np.array(cue["t"]), np.array(cue["level"])
    rod, ball_ = tube("rod", [(0, -0.5, 0), (0, 0.5, 0)], 0.138, 14), ball("tip", 0.138, 10)
    for i in range(25):
        k = i - 12
        x = k * 5.0
        edge = 1 - ease.smooth(np.clip((abs(k / 12) - 0.72) / 0.43, 0, 1))
        h = 0.055 + 1.62 * edge * np.interp(t - (12 - k) * 2.4, fine, level)
        hue = np.array([0.07, 0.86, 1.0]) * (1 - i / 24) + np.array([0.67, 0.36, 1.0]) * (i / 24)
        strength = 1.35 + 1.1 * h / 1.3
        body = part(f"Bar{i}", x, hue, strength, rod)
        pose(body, scale=np.column_stack([np.ones(len(t)), 2 * h, np.ones(len(t))]))
        for sign in (-1, 1):
            cap = part(f"Bar{i}{sign}", x, hue, strength, ball_)
            pose(cap, np.column_stack([0 * t + x * UNIT, sign * h, 0 * t]))

    # Back to typing, and send.
    part("Ring", 103, (0.72, 0.88, 1.0), 0.9, ring_of(14.0, 0.05))
    part("Keyboard", 103, (0.95, 0.99, 1.0), 1.4, outline_box(1.54, 1.10, 0.38, 0.065))
    for dx in (-0.33, 0, 0.33):
        part(f"Dot{dx}", 103, (0.95, 0.99, 1.0), 1.4, ball("dot", 0.083, 8), at=(dx, 0.17, 0))
    part("Space", 103, (0.95, 0.99, 1.0), 1.4, slab("space", 0.8, 0.14, 0.05, 0.06, bevel=0.02), at=(0, -0.18, 0))
    press = ease.bell((t - SEND) / 5)
    disc = part("Disc", 143, (0.16, 0.36, 1.0), 0.55 + 3.2 * press, slab("disc", 3.1, 3.1, 0.06, 1.55, bevel=0.02, segments=40), at=(0, 0, -0.12))
    lens = add("Lens", load("button"), inner, None, loc=(14.3, 0, 0.42))
    glass_, n = material("ButtonGlass")
    n.surface(crystal(n, abbe=20, tint=(0.86, 0.95, 1.0)))
    lens.data.materials.clear()
    lens.data.materials.append(glass_)
    pose(lens, np.column_stack([0 * t + 14.3, 0 * t, 0.42 - 0.22 * press]), scale=np.maximum(show(143), 1e-3))
    for key, a, b in (("shaft", (0, -0.70), (0, 0.78)), ("left", (-0.66, 0.12), (0, 0.80)), ("right", (0.66, 0.12), (0, 0.80))):
        part(f"Arrow.{key}", 143, (1, 1, 1), 2.4 + 5 * press, tube(f"arrow.{key}", np.column_stack([np.linspace(a[0], b[0], 6), np.linspace(a[1], b[1], 6), np.zeros(6)]), 0.115, 12), at=(0, 0, 0.0))
        for e, p in enumerate((a, b)):
            part(f"Arrow.{key}{e}", 143, (1, 1, 1), 2.4 + 5 * press, ball("arrowtip", 0.115, 8), at=(p[0], p[1], 0))

    # The drop lets go of the pointer, which turns upright and comes to rest
    # exactly as the next shot finds it: same pose, same light, same currents.
    # That shot's clock starts at the end of this one.
    ahead = t - stage.length
    late = ease.swing(ease.ramp(t, HERO - 10, stage.length))
    born = ease.spring(t, HERO, 46, 0.70) * (t >= HERO)
    spin = 360 * (1 - ease.out(ease.ramp(t, HERO, stage.length - 4), 3.0))
    sway, z, y, flash = prism.poise(ahead)
    q = mul(quat("z", np.radians(z * late)), quat("x", np.radians(84 + 6 * late)),
            quat("z", radians(30) * (1 - ease.swing(ease.ramp(t, HERO + 8, stage.length - 8)))), quat("y", np.radians(spin + y)))
    hero = Pointer(SimpleNamespace(t=ahead), **prism.GLASS, bead=6 + 20 * ease.bell((t - HERO - 6) / 10) + flash)
    middle = home + np.column_stack([0 * t, -3.0 * night, 0.5 * night]) + sway * late[:, None]
    hero.move(middle + turn(q, (0, TIP, 0)) * (prism.SCALE * born)[:, None], q, np.maximum(prism.SCALE * born, 1e-3))
    for ob in (hero.shell, hero.core, hero.bead):
        hide(ob, t >= HERO)

    dusk.floor(stage, rings=[((4.6, -6.0), X, 90.0, 2.6), ((0.0, 6.0), SEND, 80.0, 1.2)], gone=dark)
    back = ease.bezier(ease.ramp(t, X + 4, 112), 0.45, 0.0, 0.16, 1.0)
    rest = home + [0, -3.0, 0.5]
    look = np.array([0.1, -6.0, 1.7]) * (1 - back[:, None]) + (home + [0, 0, 0.3]) * (back - late)[:, None] + (rest + prism.LOOK) * late[:, None]
    camera(stage, look, 47 * (1 - back) + (92 - 3 * ease.ramp(t, 112, 380)) * (back - late) + prism.FAR * late, 40 * (1 - back) + 7.5 * (back - late) + prism.HIGH * late,
           (-13 + 5 * ease.ramp(t, 0, 40)) * (1 - back) + (4 - 6 * ease.smooth(ease.ramp(t, 100, 400))) * (back - late) + prism.SIDE * late, lens=80,
           fstop=0.12 + 0.05 * (back - late), focus=np.array([0.0, -6.0, 2.0]) * (1 - back[:, None]) + home * (back - late)[:, None] + rest * late[:, None])


class _Along:
    """Borrow the pointer's core shader for the small emblem in the bar."""

    def __init__(self, stage):
        self.stage = stage

    _along = Pointer._along


def ring_of(radius, thick):
    a = np.linspace(0, 2 * pi, 97)
    return tube(f"ring{radius}", np.column_stack([np.cos(a), np.sin(a), 0 * a]) * radius * UNIT * [1, 1, 1], thick, 10)


def outline_box(w, h, r, thick):
    p = rounded(w, h, r, 8)
    p = np.vstack([p, p[:1]])
    return tube(f"box{w}", np.column_stack([p, np.zeros(len(p))]), thick, 10)
