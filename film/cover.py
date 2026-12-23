"""The poster frame in both languages, at 3840 by 2160.

    python film/cover.py

One white beam, ten hands and the promise of the film. The scene is a frame
of the prism shot, rendered again at full size with more samples.
"""

from pathlib import Path

import cv2
import numpy as np

import cut
import grade
import plan
import shoot
import titles
import typeset
from words import WORDS

ROOT = Path(__file__).resolve().parents[1]
FRAME = 100
LINES = {"zh": "给 AI {一双手}。", "en": "Give AI {a hand}."}


def scene():
    out = ROOT / ".cache" / "cover"
    path = out / f"{FRAME:04d}.exr"
    if not path.exists():
        shoot.blender("prism", "any", "--frames", f"{FRAME},", "--scale", 150, "--samples", 256, "--out", out)
    return grade.still(path, "prism")


def poster(img, lang):
    h, w = img.shape[:2]
    surface, canvas = typeset.canvas(w, h)
    canvas.scale(w / 1920, h / 1080)
    WORDS[lang]["cover"], WORDS[lang]["cover.name"] = LINES[lang], "CyberHand"
    late = 10_000  # long after every letter has landed
    titles.draw_title(canvas, titles.Title("cover.name", 0, late, x=154, y=776, size=56, align="left", ink=titles.LIGHT, weight=600), lang, late - 1)
    titles.draw_title(canvas, titles.Title("cover", 0, late, x=148, y=906, size=150, align="left", ink=titles.LIGHT, weight=680, accent="crew"), lang, late - 1)
    page = typeset.pixels(surface)
    return np.clip(img * (1 - page[..., 3:]) + page[..., :3], 0, 1)


if __name__ == "__main__":
    img = scene()
    for lang in plan.LANGUAGES:
        out = cut.RELEASE / f"cover-{lang}.jpg"
        out.parent.mkdir(exist_ok=True)
        cv2.imwrite(str(out), (poster(img, lang)[..., ::-1] * 255 + 0.5).astype(np.uint8), [cv2.IMWRITE_JPEG_QUALITY, 95])
        print(out.name)
