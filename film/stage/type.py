"""Keys go down by themselves and the word stands up, letter by letter."""

from kit import *
import pearl
from keys import ink, keycap, legend, stroke

ROWS = [("QWERTYUIOP", 0.0), ("ASDFGHJKL", 0.48), ("ZXCVBNM", 1.42)]
PITCH = 1.92


def build(stage):
    t = stage.t
    haze = (0.86, 0.72, 0.98)
    pearl.set_up(stage, 0.5, backdrop=haze, toward=pearl.FRONT)
    text = stage.words("verbs")
    word, size = text["type"], text["type"]["size"]
    if stage.lang == "zh":
        struck = [("X", 15), ("I", 22), ("E", 30)]
        rise = [45, 60]
    else:
        struck = [("T", 15), ("Y", 22), ("P", 30), ("E", 37)]
        rise = [15, 22, 30, 37, 52]
    hits = dict(struck)

    # The keyboard, close to the lens and a little out of focus.
    shell = paint("Cap", (0.93, 0.93, 0.965), rough=0.42, spec=0.25)
    bed = add("Bed", slab("Bed", 21.4, 7.9, 0.5, 1.0, bevel=0.2, steps=8, segments=24), mat=paint("Bed", (0.80, 0.79, 0.90), rough=0.5), loc=(0, -5.6, 0.12))
    for row, (letters, shift) in enumerate(ROWS):
        for i, c in enumerate(letters):
            at = np.array([-9.5 + shift * PITCH / 2 + i * PITCH + 0.86, -3.72 - row * PITCH, 0.30])
            cap = add(f"Key.{c}", keycap("Cap"), mat=shell, loc=at)
            glow = 0 * t
            if c in hits:
                pose(cap, at + np.column_stack([0 * t, 0 * t, stroke(t, hits[c])]))
                glow = np.where(t >= hits[c] - 1, np.exp(-np.maximum(t - hits[c], 0) / 34), 0)
            legend(cap, c, text["keys"][c], (0, 0, 0.905), ink(stage, f"Ink.{c}", (0.10, 0.09, 0.16), (0.30, 0.16, 1.0), glow))
    if stage.lang == "zh":
        rows_end = -3.72 - 3 * PITCH
        space = np.array([0.4, rows_end, 0.30])
        bed.scale.y, bed.location.y = 1.26, -6.6
        bar = add("Key.space", keycap("Space", w=9.0), mat=shell)
        pose(bar, space + np.column_stack([0 * t, 0 * t, stroke(t, 45)]))

    # Each letter springs up through the floor as its key lands.
    glaze = paint("Glaze", (0.94, 0.94, 0.985), rough=0.22, spec=0.4, coat=0.4)
    glyphs = [g for g in word["glyphs"] if g["contours"]]
    left = -word["width"] / 2
    back = 2.4
    # Tails need room under the baseline, so the whole word floats a little.
    foot = min(0.0, *(p[0][1] for g in glyphs for q in g["contours"] for p in q)) - 0.02
    for i, g in enumerate(glyphs):
        me = standing(stage, "type", i)
        up = ease.spring(t, rise[i], 26, 0.50) * (t >= rise[i])
        ob = add(f"Glyph{i}", me, mat=glaze, rot=(pi / 2, 0, 0))
        tall = 1.25 * size
        pose(ob, np.column_stack([0 * t + left + g["x"] + g["advance"] / 2, 0 * t + back, -foot - tall * (1 - up)]),
             scale=np.column_stack([1 + 0.10 * (1 - up), np.clip(0.6 + 0.4 * up, 0.5, 1.2), np.ones(len(t))]))
        hide(ob, t >= rise[i] - 1)
    if stage.lang == "zh":
        small = text["pinyin"]
        for i, ((c, at), g) in enumerate(zip(struck, small["glyphs"])):
            me = standing(stage, "pinyin", i)
            ob = add(f"Pinyin.{c}", me, mat=glaze)
            up = ease.spring(t, at, 22, 0.55) * (t >= at) - ease.into(ease.ramp(t, 43, 50), 2) * 1.2
            pose(ob, np.column_stack([0 * t + left + g["x"] + g["advance"] / 2 + 0.2, 0 * t + back, -3.0 * (1 - up)]), quat("x", 0 * t + pi / 2))
            hide(ob, (t >= at - 1) & (t < 52))

    # The caret leads the way and blinks once there is nothing left to say.
    edge = [left]
    if stage.lang == "zh":
        small = text["pinyin"]["glyphs"]
        stops = [(at, left + g["x"] + g["advance"] + 0.35) for (_, at), g in zip(struck, small)]
        stops += [(f, left + g["x"] + g["advance"] * (1.0 if g["text"] != "。" else 0.52) + 0.3) for f, g in zip(rise, glyphs)]
    else:
        stops = [(f, left + g["x"] + g["advance"] + 0.25) for f, g in zip(rise, glyphs)]
    x = np.full(len(t), left - 0.1)
    for f, to in stops:
        x = x + (to - x) * ease.out(ease.ramp(t, f - 1, f + 5), 3)
    blink = np.where(t < stops[-1][0] + 16, 1.0, ((t - stops[-1][0] - 16) % 30 >= 13).astype(float))
    bar = add("Caret", slab("Caret", 0.20, 0.20, 0.92 * size, 0.09, bevel=0.05), mat=glow_mat("Caret", (0.10, 0.30, 1.0), 3.2))
    pose(bar, np.column_stack([x, 0 * t + back, 0 * t + 0.40 * size - foot]))
    hide(bar, blink > 0.5)

    # The pointer has nothing to do here except watch over the caret.
    tip = np.column_stack([x + 2.3 + 0.2 * ease.drift(t, 41, 90), 0 * t + back - 1.6, 0 * t + 0.82 * size + 0.25 * ease.drift(t, 42, 110)])
    q = mul(quat("x", np.radians(64)), LEAN, quat("y", np.radians(-18 + 6 * ease.drift(t, 43, 120))))
    hero = Pointer(stage, flow=1.8, clear=0.46, scale=1.45, bead=5 + sum(7 * ease.bell((t - f) / 3) for f in rise))
    hero.move(tip, q)

    pearl.floor(stage, fade=(26, 90), spec=0.12, paper=(0.60, 0.40, 0.90), blush=(0.90, 0.46, 0.74), backdrop=haze)
    u = ease.ramp(t, 0, stage.length)
    # The picture follows the caret until word and pointer sit in it together.
    right = stops[-1][1] + 2.3 + 2.7
    aim = 0.3 + (0.45 * (left + right) - 0.3) * ease.swing(ease.ramp(t, 8, 76))
    camera(stage, np.column_stack([aim, 0 * t + 0.2, 0 * t + 1.35]), (46 - 3.5 * ease.smooth(u)) * max(1, (right - left) / 14.2), 27 - 2 * u, 11 - 15 * u, lens=80, fstop=0.16, focus=(0, back, 2.2))
