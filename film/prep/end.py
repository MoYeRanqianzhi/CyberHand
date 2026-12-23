"""The last page: name, promise and where to go from here."""

from pathlib import Path
import sys

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "film"))
import typeset  # noqa: E402
from prep.title import hang, sheet  # noqa: E402
from words import WORDS  # noqa: E402


def prepare(lang):
    art = ROOT / ".cache" / "art" / f"end-{lang}"
    sheet(art / "mark.png", typeset.line("CyberHand", 5.4, 600, tracking=-30), 30, 9, 6000)
    size = 1.75 if lang == "zh" else 1.6
    sheet(art / "tag.png", typeset.line(WORDS[lang]["tag"], size, 550), 16, 3.2, 4000, hang(lang, size))
    size = 1.10 if lang == "zh" else 1.02
    sheet(art / "open.png", typeset.line(WORDS[lang]["end.open"], size, 500, tracking=-8), 16, 2.0, 4000, hang(lang, size))
    sheet(art / "url.png", typeset.line(WORDS[lang]["end.url"], 0.92, 520, tracking=-4), 24, 2.0, 6000)
