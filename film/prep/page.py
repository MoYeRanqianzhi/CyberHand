"""The page and the cursor that edits it.

The title is not an overlay. It is printed on the floor of the set, and the
cursor reveals it, selects two words and types over them. Everything is laid
out in stage units, so the artwork and the glass meet to the pixel.
"""

from concurrent.futures import ProcessPoolExecutor
from pathlib import Path
import sys

import cv2
import numpy as np
import skia

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "film"))
import ease  # noqa: E402
import plan  # noqa: E402
import typeset  # noqa: E402
from words import WORDS  # noqa: E402

LENGTH = plan.SHOTS["page"][1]
WIDTH, HEIGHT = 40.0, 22.5
ART = 3840  # pixels across the page
INK = 0xFF0E1016
SIZE = {"zh": 2.75, "en": 2.5}
BASE = 0.55

# The performance, in frames from the start of the film.
SWEEP = (52, 148)
REACH = (166, 196)
PICK = (204, 240)
KEYS = (270, 285)
LEAVE = (296, 342)
WAKE = 360


class Page:
    def __init__(self, lang):
        words, size = WORDS[lang], SIZE[lang]
        self.size = size
        line = lambda s: typeset.line(s, size, 600)
        self.before = line(words["page.before"])
        self.pick = line(words["page.pick"])
        # A final full stop hangs, or the line would look off center.
        hang = 0.42 * size if lang == "zh" else 0.1 * size
        self.left = -(self.before.width - hang) / 2
        n = len(words["page.pick"])
        self.split = self.before.glyphs[n].x
        gap = 0.0 if words["page.tail"].startswith(" ") else 0.24 * size
        self.ai = line("AI")
        after = self.ai.width + gap + self.before.width - self.split
        self.left2 = -(after - hang) / 2
        self.shift = self.left2 + self.ai.width + gap - (self.left + self.split)
        self.count = n

    def motion(self):
        """Tip positions on the page for each frame of the shot."""
        t = np.arange(-1, LENGTH + 1)
        right = -self.left
        mid = BASE + 0.36 * self.size
        rest = (self.left2 + self.ai.width * 0.80, BASE + 0.10, 0)
        keys = [
            (0, (-0.62, 1.15, 0)),
            (16, (-0.62, 1.15, 0)),
            (SWEEP[0], (self.left - 0.9, BASE - 0.95, 0), ease.swing),
            (SWEEP[1], (right + 0.7, BASE - 0.75, 0)),
            (REACH[0], (right + 0.7, BASE - 0.75, 0)),
            (REACH[1], (self.left - 0.06, mid, 0), ease.glide),
            (PICK[0], (self.left - 0.06, mid, 0)),
            (PICK[1], (self.left + self.split - 0.02, mid - 0.12, 0)),
            (LEAVE[0], (self.left + self.split - 0.02, mid - 0.12, 0)),
            (LEAVE[1], rest, ease.swing),
        ]
        tip = ease.track(t, keys)
        # A hand travels in shallow arcs, never along a ruler.
        for a, b, lift in ((16, SWEEP[0], -0.9), (SWEEP[0], SWEEP[1], -0.32), (REACH[0], REACH[1], 1.3), (LEAVE[0], LEAVE[1], -0.8)):
            tip[:, 1] += lift * np.sin(np.pi * ease.smoother(ease.ramp(t, a, b)))
        return t, tip

    def reveal(self, tip_x):
        """How far each letter has come up as the tip passes under it."""
        done = np.maximum.accumulate(np.where(np.arange(-1, LENGTH + 1) < SWEEP[0] - 2, -1e3, tip_x))
        x = np.array([self.left + g.x + 0.5 * g.advance for g in self.before.glyphs])
        behind = np.clip((done[:, None] - x[None] + 0.35) / 2.2, 0, 1)
        # The tip stops just past the line. Let the last letters settle.
        rest = ease.ramp(np.arange(-1, LENGTH + 1), SWEEP[1] - 8, SWEEP[1] + 12)
        return ease.smooth(np.maximum(behind, rest[:, None] * (behind > 0)))


def draw(canvas, page, f, tip, seen):
    """Paint the page at frame `f`, in stage units with y pointing up."""
    paint = skia.Paint(AntiAlias=True, Color=INK)
    typed = f >= KEYS[0]
    slide = float(ease.spring(f, KEYS[0], 30, 0.86)) if typed else 0.0
    if PICK[0] <= f < KEYS[0]:
        # The highlight snaps from letter to letter, like a real selection.
        ends = [self_x for self_x in [page.left + g.x for g in page.before.glyphs[1 : page.count + 1]]]
        edge = max([page.left] + [e for e, g in zip(ends, page.before.glyphs) if tip[0] > e - 0.55 * g.advance])
        if edge > page.left:
            pad = 0.03 * page.size
            box = skia.Rect.MakeLTRB(page.left - pad, -(BASE + 0.98 * page.size), edge + pad, -(BASE - 0.24 * page.size))
            canvas.drawRoundRect(box, 0.07, 0.07, skia.Paint(AntiAlias=True, Color=0xFFB4D4FF))
    for i, g in enumerate(page.before.glyphs):
        if typed and i < page.count:
            continue
        a = seen[i]
        if a <= 0:
            continue
        canvas.save()
        canvas.translate(page.left + g.x + (page.shift * slide if i >= page.count else 0), -BASE + g.y + 0.16 * page.size * (1 - a))
        paint.setAlphaf(float(a))
        canvas.drawPath(g.path, paint)
        canvas.restore()
    paint.setAlphaf(1.0)
    if typed:
        x = page.left + (page.left2 - page.left) * slide
        for i, g in enumerate(page.ai.glyphs):
            if f < KEYS[i]:
                break
            grow = float(ease.out(ease.ramp(f, KEYS[i] - 1, KEYS[i] + 6)))
            canvas.save()
            canvas.translate(x + g.x, -BASE)
            paint.setAlphaf(0.35 + 0.65 * grow)
            canvas.drawPath(g.path, paint)
            canvas.restore()
            end = x + g.x + g.advance
        if f < LEAVE[0] + 30 and (f - KEYS[1]) % 60 < 34 or f < KEYS[1] + 20:
            caret = skia.Rect.MakeXYWH(end + 0.02 * page.size, -(BASE + 0.84 * page.size), 0.055 * page.size, 0.98 * page.size)
            canvas.drawRoundRect(caret, 0.03, 0.03, skia.Paint(AntiAlias=True, Color=0xFF1F6BFF))


def _frames(job):
    lang, frames = job
    page = Page(lang)
    t, tip = page.motion()
    seen = page.reveal(tip[:, 0])
    out = ROOT / ".cache" / "art" / f"page-{lang}"
    surface, canvas = typeset.canvas(WIDTH, HEIGHT, ART / WIDTH)
    canvas.translate(WIDTH / 2, HEIGHT / 2)
    for f in frames:
        canvas.clear(skia.ColorWHITE)
        draw(canvas, page, f, tip[f + 1], seen[f + 1])
        img = surface.makeImageSnapshot().toarray(colorType=skia.kBGRA_8888_ColorType)
        cv2.imwrite(str(out / f"{f:04d}.png"), img[..., :3], [cv2.IMWRITE_PNG_COMPRESSION, 1])


# After the last keystroke the page holds still, so one sharp print of the
# area under the closing camera replaces the whole-page sequence.
STILL = LEAVE[0] + 30
CLOSE = (18.0, 10.125)


def prepare(lang, workers=12):
    page = Page(lang)
    t, tip = page.motion()
    cue = ROOT / ".cache" / "cue" / f"page-{lang}.npz"
    cue.parent.mkdir(parents=True, exist_ok=True)
    center = np.array([page.left2 + page.ai.width * 0.5, BASE + 0.1])
    np.savez(cue, tip=tip, close=center, ai=[page.left2, page.ai.width], size=page.size)
    out = ROOT / ".cache" / "art" / f"page-{lang}"
    out.mkdir(parents=True, exist_ok=True)
    surface, canvas = typeset.canvas(*CLOSE, 4608 / CLOSE[0])
    canvas.clear(skia.ColorWHITE)
    canvas.translate(CLOSE[0] / 2 - center[0], CLOSE[1] / 2 + center[1])
    draw(canvas, page, LENGTH - 1, tip[-1], np.ones(len(page.before.glyphs)))
    img = surface.makeImageSnapshot().toarray(colorType=skia.kBGRA_8888_ColorType)
    cv2.imwrite(str(out / "close.png"), img[..., :3])
    frames = np.arange(STILL + 1)
    with ProcessPoolExecutor(workers) as pool:
        list(pool.map(_frames, [(lang, frames[i::workers]) for i in range(workers)]))


if __name__ == "__main__":
    for lang in sys.argv[1:] or plan.LANGUAGES:
        prepare(lang)
        print("page", lang, "ready")
