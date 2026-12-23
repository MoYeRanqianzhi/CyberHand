"""The agents that have been verified to work with CyberHand as real
clients. Names are plain text: none of these projects endorse the film."""

from pathlib import Path
import json
import sys

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "film"))
import typeset  # noqa: E402
from prep.verbs import pack  # noqa: E402

NAMES = ["Claude Code", "Codex", "Gemini CLI", "OpenCode"]


def prepare(lang):
    path = ROOT / ".cache" / "cue" / f"agents-{lang}.json"
    path.write_text(json.dumps([pack(typeset.line(name, 5.0, 650, tracking=-30)) for name in NAMES]), "utf-8")
