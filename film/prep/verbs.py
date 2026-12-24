"""Four words that act out their own meaning, and the keys that type one."""

from pathlib import Path
import json
import sys

import numpy as np

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "film"))
import plan  # noqa: E402
import solids  # noqa: E402
import typeset  # noqa: E402
from words import WORDS  # noqa: E402

LEGENDS = ["QWERTYUIOP", "ASDFGHJKL", "ZXCVBNM"]


def pack(line, hang=0.0):
    return dict(size=line.size, width=line.width - hang, glyphs=typeset.outlines(line))


def carve(path, **words):
    """The letters that stand up as solids, each centered on its advance."""
    out = {}
    for name, (word, depth, edge) in words.items():
        for i, g in enumerate(g for g in word["glyphs"] if g["contours"]):
            for part, data in zip("vfn", solids.solid(g["contours"], depth, edge, center=(g["advance"] / 2, 0))):
                out[f"{name}{i}.{part}"] = data
    np.savez(path, **out)


def prepare(lang):
    words = WORDS[lang]["verbs"]
    size = 5.2 if lang == "zh" else 4.4
    out = {}
    for key, text in zip(("click", "drag", "type"), words):
        hang = 0.42 * size if lang == "zh" else 0.0
        out[key] = pack(typeset.line(text, size, 700, tracking=-18), hang)
    if lang == "zh":
        # Chinese is typed by sound. The input method shows the letters
        # first and turns them into the character on the space bar.
        out["pinyin"] = pack(typeset.line("xie", 2.6, 500, tracking=20))
    out["keys"] = {c: pack(typeset.line(c, 0.62, 550)) for row in LEGENDS for c in row}
    cue = ROOT / ".cache" / "cue"
    cue.mkdir(parents=True, exist_ok=True)
    (cue / f"verbs-{lang}.json").write_text(json.dumps(out), "utf-8")
    carve(cue / f"drag-{lang}.npz", drag=(out["drag"], 1.15, 0.09))
    carve(cue / f"type-{lang}.npz", type=(out["type"], 1.1, 0.09), **({"pinyin": (out["pinyin"], 0.5, 0.05)} if lang == "zh" else {}))


if __name__ == "__main__":
    for lang in sys.argv[1:] or plan.LANGUAGES:
        prepare(lang)
        print("verbs", lang, "ready")
