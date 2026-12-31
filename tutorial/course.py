"""Shared cut list. Printed words never come from a pronunciation alias."""
from hashlib import sha256
from pathlib import Path
import json
import re

ROOT = Path(__file__).resolve().parent
ASSETS = ROOT / "assets"
LESSONS = ROOT / "lessons"
BUILD = ROOT / ".build"
RELEASE = ROOT / "release"
LANG = {"zh": "中国话", "en": "English"}
LEXICON = LESSONS / "reading.jsonl"
# Technical names in the Chinese reading copy use the checkpoint's own
# phone inventory. Keep these separate from display strings and from the
# pinyin reader, which expects exactly one syllable per Chinese character.
TERMS = json.loads((LESSONS / "terms.json").read_text(encoding="utf-8"))
ENGLISH = re.compile(r"([A-Za-z]+(?:[ '-][A-Za-z]+)*)")
# "studio" is the example provider name in the local Ollama chapter.
# Keep its model and input modes in the same catalogue as the cloud routes.
# Its chapter has a different ID and a separate installation walkthrough.
CATALOG = {r["id"]: r for r in json.loads((LESSONS / "routes.json").read_text(encoding="utf-8"))}
STUDIO = CATALOG["studio"]
ROUTES = {key: row for key, row in CATALOG.items() if key != "studio"}


def chapters(select=()):
    """Give each beat a stable global name so a new take only moves its tail."""
    # argparse passes None when no chapter filter was supplied. Treat
    # a full build like the default empty tuple used by the Python API.
    select = select or ()
    found = set()
    result = []
    for file in sorted(LESSONS.glob("[0-9]*.json")):
        for chapter in json.loads(file.read_text(encoding="utf-8")):
            if select and chapter["id"] not in select:
                continue
            for row in [chapter, *chapter["beats"]]:
                key = row["id"]
                if key in found or not re.fullmatch(r"[a-z0-9-]+", key):
                    raise ValueError(f"Invalid or duplicate cue in {file.name}: {key}")
                if not all(row[k].strip() for k in LANG):
                    raise ValueError("Missing translation " + key)
                found.add(key)
            result.append(chapter)
    if not result or set(select) - {c["id"] for c in result}:
        raise ValueError(f"Unknown chapter selection {select}")
    return result


def spoken(beat, lang):
    return beat["say"] if lang == "zh" else beat.get("voice_en", beat["en"])


def terms(text):
    """Return the exact word/phone pairs used to record this Chinese take."""
    # The recording pass and the delivery kit share this check. Even a
    # machine without the synthesis environment should tell an editor
    # *where* to add a new reading, including its case and word breaks.
    labels = ENGLISH.findall(text)
    missing = sorted({w for w in labels if not isinstance(TERMS.get(w), str) or not TERMS[w].strip()})
    if missing:
        raise ValueError("Add pronunciations to lessons/terms.json for " + ", ".join(map(repr, missing)))
    return {word: TERMS[word] for word in labels}


def settings(beat, lang):
    # Keep the intonation of individual takes repeatable even when other
    # chapters are inserted, re-timed or recorded on different days.
    seed = int(sha256((beat["id"] + lang).encode()).hexdigest()[:7], 16)
    return {
        "seed": seed + beat.get("take_" + lang, 0),
        "language": {"zh": "chinese", "en": "english"}[lang],
        "noise_scale": .47, "noise_scale_w": .43, "sdp_ratio": .27,
        # This is VITS duration, so a lower number means faster speech.
        # The two language fronts predict different syllable lengths.
        "length_scale": beat.get("rate_" + lang, .835 if lang == "zh" else .98),
        "max_chars": 168, "sentence_pause": .23, "clause_pause": .11,
    }


def signature(beat, lang):
    opts = settings(beat, lang)
    opts["input"] = spoken(beat, lang)
    if "|" in opts["input"]:
        # English letters can run together even across punctuation.
        # A bar in the pronunciation copy requests separate performances.
        # Only these takes depend on the spelling edit in voice/record.py.
        opts["delivery"] = "quick-spelling-v3"
        opts["letters"] = {k: TERMS[k] for k in ("C", "H")}
    if lang == "zh":
        if ENGLISH.search(opts["input"]):
            opts["segments"] = "zh-en-glossary-v1"
            opts["terms"] = terms(opts["input"])
        # Unrelated new readings do not invalidate existing takes.
        opts["overrides"] = [e for e in map(json.loads, LEXICON.read_text(encoding="utf-8").splitlines())
                             if e["word"] in opts["input"]]
    return sha256(json.dumps(opts, sort_keys=True, ensure_ascii=False).encode()).hexdigest()[:14]


def take(beat, lang):
    return BUILD / "takes" / lang / (beat["id"] + "-" + signature(beat, lang) + ".flac")
