"""What is said at the glass bar, and when each syllable lands."""

from pathlib import Path
import json
import sys

import numpy as np

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "film"))
import plan  # noqa: E402
import typeset  # noqa: E402
from words import WORDS  # noqa: E402
from prep.verbs import pack  # noqa: E402

LENGTH = plan.SHOTS["ask"][1]
# (frame, loudness, number of characters revealed so far)
SPEECH = {
    "zh": [(156, 0.8, 1), (168, 0.9, 2), (183, 0.75, 3), (204, 0.95, 4), (217, 0.85, 5), (229, 0.45, 6), (246, 1.0, 7), (260, 0.8, 8), (277, 0.95, 10)],
    "en": [(156, 0.8, 3), (174, 1.0, 7), (187, 0.7, 12), (212, 1.0, 19), (240, 0.95, 23), (254, 0.6, 26)],
}


def loudness(lang, step=0.25):
    """Envelope of the voice, sampled several times a frame."""
    t = np.arange(-60, LENGTH + 2, step)
    rng = np.random.default_rng(7)
    level = np.zeros(len(t))
    for f, a, _ in SPEECH[lang]:
        s = t - f
        level = np.maximum(level, a * np.where(s < 0, np.exp(-(s / 2.2) ** 2), np.exp(-(s / 9.5) ** 2)))
    # Vocal cords flutter. The meter shows it as uneven neighboring bars.
    flutter = np.interp(t, np.arange(-60, LENGTH + 8, 2.6), rng.uniform(0.55, 1.12, int((LENGTH + 68) / 2.6) + 1))
    return t, np.clip(level * flutter + 0.03, 0, 1)


def prepare(lang):
    t, level = loudness(lang)
    out = {
        "alt": pack(typeset.line("Alt", 0.56, 550, tracking=-10)),
        "x": pack(typeset.line("X", 0.68, 550)),
        "clock": [pack(typeset.line(f"00:0{s}", 1.6, 500, tracking=10)) for s in range(5)],
        "t": t.tolist(),
        "level": level.round(4).tolist(),
    }
    path = ROOT / ".cache" / "cue" / f"ask-{lang}.json"
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(out), "utf-8")


if __name__ == "__main__":
    for lang in sys.argv[1:] or plan.LANGUAGES:
        prepare(lang)
        print("ask", lang, "ready")
