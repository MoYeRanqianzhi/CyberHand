"""The word is luggage. It leans, lags and lands where it was meant to."""

from kit import *
import pearl
from desk import ring

GRAB, DROP = 14, 60


def build(stage):
    t = stage.t
    haze = (0.66, 0.70, 0.98)
    pearl.set_up(stage, 0.5, backdrop=haze, toward=pearl.FRONT)
    word = stage.words("verbs")["drag"]
    half = word["width"] / 2
    start, end = -9.6, 5.4
    pull = lambda f: start + (end - start) * ease.bezier(ease.ramp(f, GRAB + 3, DROP), 0.5, 0.0, 0.22, 1.0)
    hand = pull(t)

    # The hand holds the end of the word. Every letter further back hangs
    # on a softer spring, so the word stretches out and gathers again.
    fine = np.arange(-8, stage.length + 2, 0.25)
    glaze = paint("Glaze", (0.93, 0.94, 0.985), rough=0.24, spec=0.4, coat=0.4)
    glyphs = [g for g in word["glyphs"] if g["contours"]]
    # The hand takes the word just past its full stop and covers none of it.
    lead = max(g["x"] + p[0][0] for g in glyphs for q in g["contours"] for p in q) - half + 0.4
    # Tails need room under the baseline, so the whole word floats a little.
    foot = min(0.0, *(p[0][1] for g in glyphs for q in g["contours"] for p in q)) - 0.02
    for i, g in enumerate(glyphs):
        k = 0.50 * 0.60 ** (len(glyphs) - 1 - i)
        c = 2 * 0.60 * np.sqrt(k)
        x, v, xs, acc = start, 0.0, [], []
        for f in fine:
            a = k * (pull(f) - x) - c * v
            v += a * 0.25
            x += v * 0.25
            xs.append(x)
            acc.append(a)
        x = np.interp(t, fine, xs)
        tilt = np.interp(t, fine, np.gradient(xs, fine))
        middle = g["x"] + g["advance"] / 2
        me = standing(stage, "drag", i)
        pivot = add(f"Pivot{i}")
        ob = add(f"Glyph{i}", me, pivot, glaze, rot=(pi / 2, 0, 0))
        ob.location = (0, 0, g["y"] - foot)
        # Leaning back while pulled, forward for a moment on arrival.
        pose(pivot, np.column_stack([x + middle - half, 0 * t, 0 * t]), quat("y", np.radians(np.clip(-tilt * 40, -21, 21))))

    # The place it is going, marked out on the floor.
    hue, n = material("Target")
    x = n("SeparateXYZ", Vector=n("TexCoord").outputs["Generated"]).outputs["X"]
    level = 0.9 + 3.0 * ease.bell((t - DROP - 2) / 9) + 0.25 * np.sin(t / 7)
    fade = ease.smooth(ease.ramp(t, 0, 14)) * (1 - 0.65 * ease.smooth(ease.ramp(t, DROP + 18, DROP + 46)))
    n.surface(n("MixShader", Fac=n.value(fade), i1=n("BsdfTransparent"), i2=n("Emission", Color=n.ramp(x, palette.STOPS), Strength=n.value(level))))
    frame = add("Target", ring("target", 2 * half + 1.2, 3.4, 1.2, thick=0.07, gap=0.2), mat=hue, loc=(end, 0, 0.06))
    frame.visible_shadow = False

    grip = np.array([lead, -0.75, 0.62 * word["size"]])
    off = 1 - ease.out(ease.ramp(t, -16, GRAB - 2), 2.2)
    away = ease.swing(ease.ramp(t, DROP + 8, 124))
    tip = np.column_stack([hand + grip[0] + 5 * off + 1.0 * away, grip[1] - 5 * off - 1.4 * away, grip[2] + 3.5 * off + 1.5 * away])
    speed = np.gradient(hand)
    q = mul(quat("z", np.radians(-8)), quat("x", np.radians(48)), quat("y", np.radians(np.clip(speed * 30, 0, 26))), LEAN, quat("y", np.radians(-16)))
    hold = ease.smooth(ease.ramp(t, GRAB - 3, GRAB)) * (1 - ease.smooth(ease.ramp(t, DROP, DROP + 6)))
    hero = Pointer(stage, flow=1.8, clear=0.46, scale=1.55, bead=4 + 8 * hold + 9 * ease.bell((t - DROP) / 5))
    hero.move(hero.clear(tip, q), q)

    pearl.floor(stage, rings=[((end, 0), DROP)], fade=(26, 90), spec=0.12, paper=(0.38, 0.46, 0.90), blush=(0.56, 0.42, 0.92), backdrop=haze)
    u = ease.ramp(t, 0, stage.length)
    # The picture settles on the word and the hand together, so a longer word
    # is seen from a little further away.
    right = lead + 2.9
    follow = ease.track(t, [(0, -6.4 - (right - half) / 4), (DROP + 26, end + (right - half) / 2)], ease.swing)
    camera(stage, np.column_stack([follow, 0 * t, 0 * t + 1.7]), (46 - 3 * u) * max(1, (right + half) / 12.4), 20 + 3 * u, -11 + 15 * ease.smooth(u), lens=80, fstop=0.2, focus=np.column_stack([hand, 0 * t, 0 * t + 2]))
