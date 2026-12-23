"""Capture every window of the launch, frame by frame, in both languages."""

from concurrent.futures import ProcessPoolExecutor
from pathlib import Path
from urllib.parse import quote
import hashlib
import json
import os
import sys

import numpy as np
from playwright.sync_api import sync_playwright

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "film"))
import plan  # noqa: E402
import typeset  # noqa: E402
from words import WORDS  # noqa: E402
from prep.crew import NAMES, WINDOWS, clock, times  # noqa: E402
from prep.see import browser  # noqa: E402
from prep.verbs import pack  # noqa: E402

# Work runs through two shots with a frozen one between them.
FRAMES = plan.SHOTS["swarm"][1] + plan.SHOTS["done"][1]
DOTS = 5


def _window(job):
    lang, name, first, last = job
    out = ROOT / ".cache" / "art" / f"office-{lang}" / name
    out.mkdir(parents=True, exist_ok=True)
    w, h = WINDOWS[name]
    file = "launch" if name == "plan" else "office"
    url = (ROOT / f"film/ui/{file}.html").as_uri() + f"?lang={lang}&win={name}&at={quote(json.dumps(times(name)))}"
    with sync_playwright() as play:
        chrome = browser(play)
        page = chrome.new_page(viewport={"width": w, "height": h}, device_scale_factor=DOTS)
        page.goto(url)
        page.evaluate("document.fonts.ready")
        page.add_style_tag(content="body{background:#fdfdff !important}")
        last_shot = None
        for f in range(first, last):
            # The apps move in steps of two frames. Nobody can see more.
            path = out / f"{f:04d}.jpg"
            if f % 2 and last_shot:
                path.unlink(missing_ok=True)
                os.link(last_shot, path)
                continue
            page.evaluate("f => seek(f)", f)
            path.unlink(missing_ok=True)
            page.screenshot(path=path, type="jpeg", quality=94)
            last_shot = path
        chrome.close()


def film(lang, shot):
    """One picture per film frame, picked by the working clock."""
    art = ROOT / ".cache" / "art"
    out = art / f"office-{lang}-{shot}"
    source = art / f"office-{lang}"
    for name in WINDOWS:
        (out / name).mkdir(parents=True, exist_ok=True)
        for f, tau in enumerate(clock(shot, range(plan.SHOTS[shot][1]))):
            path = out / name / f"{f:04d}.jpg"
            path.unlink(missing_ok=True)
            os.link(source / name / f"{int(np.clip(tau, 0, FRAMES - 1)):04d}.jpg", path)


def prepare(lang, shot=None, workers=14):
    capture(lang, workers)
    cue = ROOT / ".cache" / "cue" / f"office-{lang}.json"
    cue.write_text(json.dumps({
        "names": [pack(typeset.line(name, 1.05, 650, tracking=-6)) for name in NAMES[lang]],
        "esc": pack(typeset.line("esc", 0.50, 600, tracking=-10)),
        "done": pack(typeset.line(WORDS[lang]["done"], 3.5 if lang == "zh" else 2.9, 680, tracking=-26)),
        "sum": pack(typeset.line(WORDS[lang]["done.sum"], 1.5 if lang == "zh" else 1.42, 500, tracking=-4)),
    }), "utf-8")
    if shot:
        film(lang, shot)


def capture(lang, workers):
    """Film the windows whose page or schedule has changed since last time."""
    out = ROOT / ".cache" / "art" / f"office-{lang}"
    cut = [round(FRAMES * k / 6) * 2 for k in range(3)] + [FRAMES]
    jobs, marks = [], {}
    for name in WINDOWS:
        page = (ROOT / f"film/ui/{'launch' if name == 'plan' else 'office'}.html").read_text("utf-8")
        print_ = hashlib.sha1(json.dumps([page, WINDOWS[name], times(name), FRAMES, DOTS]).encode()).hexdigest()
        mark = out / name / "mark"
        if not mark.exists() or mark.read_text() != print_:
            mark.unlink(missing_ok=True)
            marks[mark] = print_
            jobs += [(lang, name, a, b) for a, b in zip(cut, cut[1:])]
    if jobs:
        with ProcessPoolExecutor(workers) as pool:
            list(pool.map(_window, jobs))
    for mark, print_ in marks.items():
        mark.write_text(print_)


if __name__ == "__main__":
    for lang in sys.argv[1:] or plan.LANGUAGES:
        prepare(lang)
        print("office", lang, "ready")
