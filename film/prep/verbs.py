"""Four words that act out their own meaning, and the keys that type one."""

from pathlib import Path
import json
import sys

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "film"))
import plan  # noqa: E402
import typeset  # noqa: E402
from words import WORDS  # noqa: E402

LEGENDS = ["QWERTYUIOP", "ASDFGHJKL", "ZXCVBNM"]


def pack(line, hang=0.0):
    return dict(size=line.size, width=line.width - hang, glyphs=typeset.outlines(line))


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
    path = ROOT / ".cache" / "cue" / f"verbs-{lang}.json"
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(out), "utf-8")


if __name__ == "__main__":
    for lang in sys.argv[1:] or plan.LANGUAGES:
        prepare(lang)
        print("verbs", lang, "ready")
