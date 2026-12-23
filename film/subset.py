"""Bundle the Chinese characters this film uses, and only those.

    python film/subset.py [path/to/NotoSansSC-VF.ttf]

The full variable font is about 17 MB. The film needs a few hundred glyphs
of it, so anyone can rebuild the film without installing a font. Run this
again after changing Chinese wording. film/typeset.py refuses to draw a
character that is missing.
"""

from pathlib import Path
import re
import sys

from fontTools import subset

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "film"))
OUT = ROOT / "assets" / "fonts" / "NotoSansSC.ttf"
FULL = Path("C:/Windows/Fonts/NotoSansSC-VF.ttf")


def characters():
    """Everything Chinese in the wording, the interfaces and the badges."""
    text = "".join(p.read_text("utf-8") for p in (ROOT / "film").rglob("*") if p.suffix in (".py", ".html"))
    return "".join(sorted(set(re.findall(r"[\u2000-\u206f\u2e80-\u9fff\uf900-\ufaff\uff00-\uffef]", text)) | set(map(chr, range(32, 127)))))


if __name__ == "__main__":
    source = Path(sys.argv[1]) if len(sys.argv) > 1 else FULL
    options = subset.Options(layout_features=["kern", "liga", "vert"], name_IDs=["*"], notdef_outline=True)
    font = subset.load_font(str(source), options)
    maker = subset.Subsetter(options)
    maker.populate(text=characters())
    maker.subset(font)
    subset.save_font(font, str(OUT), options)
    print(f"{OUT.name}: {len(characters())} characters, {OUT.stat().st_size / 1024:.0f} KB")
