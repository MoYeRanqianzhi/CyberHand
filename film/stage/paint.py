"""The dot was a sun all along. Pull back while the agent paints the rest.

The picture is the one an agent really painted through `cyberhand use`.
"""

from kit import *
import pearl

DONE = 150
PIXEL = 0.05  # stage units to a pixel of the original canvas
SUN, RADIUS = np.array([(558 - 400) * PIXEL, (240 - 131) * PIXEL]), 75 * PIXEL
WHITE = (0.90, 0.895, 0.90)  # the bare canvas and the board around it
# The first frame: how far away, close enough to hide the edge of the board, and
# how far past the sun it looks. The sun opens in the upper right third. A lone
# red disc in the middle of a white page would read as a flag.
OPEN, PAST = 58.0, np.array([-4.2, -1.5])


def build(stage):
    t = stage.t
    haze = (0.985, 0.90, 0.93)
    pearl.set_up(stage, 0.5, backdrop=haze)

    w, h, deep = 43.0, 27.0, 0.7
    board = paint("Board", WHITE, rough=0.5, spec=0.15)
    add("Board", slab("Board", w, h, deep, 1.1, bevel=0.14, steps=8, segments=20), mat=board, loc=(0, 0, deep / 2 + 0.25))
    top = deep + 0.25
    mat, n = material("Canvas")
    tex = picture(n, CACHE / "art" / "paint" / "0000.png", n("TexCoord").outputs["UV"], DONE + 1, extension="EXTEND")
    n.surface(n("BsdfPrincipled", Base_Color=n("Mix", {"data_type": "RGBA", "blend_type": "MULTIPLY"}, i0=1.0, i6=tex.outputs["Color"], i7=WHITE).outputs[2],
                Roughness=0.5, Specular_IOR_Level=0.12))
    sheet = mesh("Canvas", [(-20, -12, 0), (20, -12, 0), (20, 12, 0), (-20, 12, 0)], [(0, 1, 2, 3)])
    sheet.uv_layers.new(name="UV").data.foreach_set("uv", np.array([0, 0, 1, 0, 1, 1, 0, 1], np.float32))
    add("Canvas", sheet, mat=mat, loc=(0, 0, top + 0.006))

    # The hand is always at the wet edge, then steps back to look.
    brush = (stage.cue("brush") - [400, 240]) * [PIXEL, -PIXEL]
    away = ease.swing(ease.ramp(t, DONE - 6, DONE + 34))[:, None]
    spot = brush * (1 - away) + np.array([19.4, -4.6]) * away
    lift = 0.50 + 0.35 * np.abs(np.sin(t * 0.55)) * (1 - away[:, 0]) + 2.6 * away[:, 0] + 0.12 * ease.drift(t, 51, 150)
    tip = np.column_stack([spot, top + lift])
    v = np.gradient(tip, axis=0)
    q = mul(quat("y", np.radians(np.clip(v[:, 0] * 9, -16, 16))), quat("x", np.radians(np.clip(-v[:, 1] * 9, -12, 12))), LEAN,
            quat("x", np.radians(-3 + 17 * away[:, 0])), quat("y", np.radians(-9)))
    hero = Pointer(stage, flow=2.0, clear=0.46, scale=2.1, bead=6)
    # Open straight above, with the sun just where the dot was in the last cut.
    back = ease.bezier(ease.ramp(t, -4, 176), 0.32, 0.0, 0.18, 1.0)
    rest = ease.ramp(t, 100, stage.length + 30)
    high, side = 89.5 - 31.5 * back, -7 * back + 5 * ease.smooth(rest)
    hero.move(hero.clear(tip, q, top, 0.05, sight=(high, side)), q)

    pearl.floor(stage, fade=(46, 140), spec=0.1, paper=(0.88, 0.855, 0.87), backdrop=haze)
    look = np.array([*(SUN + PAST), top]) * (1 - back[:, None]) + np.array([0.3, 4.4, top]) * back[:, None]
    camera(stage, look, np.exp(np.log(OPEN) * (1 - back) + np.log(134.0) * back) - 5 * ease.smooth(rest),
           high, side, lens=80, fstop=0.12, focus=(0, 0, top))
