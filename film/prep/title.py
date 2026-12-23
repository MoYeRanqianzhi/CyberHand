"""The wordmark and the line under it, as ink on a clear sheet."""

from pathlib import Path
import sys

import cv2
import numpy as np
import skia

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "film"))
import plan  # noqa: E402
import typeset  # noqa: E402
from words import WORDS  # noqa: E402

INK = 0xFF0E1016


def sheet(path, line, width, height, dots, hang=0.0):
    """Print one centered line. The sheet's middle sits on the baseline's
    optical center, so the stage only needs a position and a size."""
    surface, canvas = typeset.canvas(width, height, dots / width)
    canvas.translate(width / 2 - (line.width - hang) / 2, height / 2 + 0.36 * line.size)
    canvas.drawPath(line.path(), skia.Paint(AntiAlias=True, Color=INK))
    img = surface.makeImageSnapshot().toarray(colorType=skia.kBGRA_8888_ColorType)
    # Keep the ink color under transparent pixels, or edges would go gray.
    img[..., :3] = [INK & 255, INK >> 8 & 255, INK >> 16 & 255]
    path.parent.mkdir(parents=True, exist_ok=True)
    cv2.imwrite(str(path), img)


def hang(lang, size):
    return (0.46 if lang == "zh" else 0.12) * size


def prepare(lang):
    art = ROOT / ".cache" / "art" / f"title-{lang}"
    sheet(art / "mark.png", typeset.line("CyberHand", 5.4, 600, tracking=-30), 30, 9, 6000)
    size = 1.75 if lang == "zh" else 1.6
    sheet(art / "tag.png", typeset.line(WORDS[lang]["tag"], size, 550), 16, 3.2, 4000, hang(lang, size))


if __name__ == "__main__":
    for lang in sys.argv[1:] or plan.LANGUAGES:
        prepare(lang)
        print("title", lang, "ready")
