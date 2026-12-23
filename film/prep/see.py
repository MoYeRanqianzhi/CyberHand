"""Photograph the launch planner part by part, for the exploded view."""

from pathlib import Path
import json
import sys

from playwright.sync_api import sync_playwright

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "film"))
import plan  # noqa: E402

DOTS = 12  # texture pixels per CSS pixel, 120 to a stage unit


def browser(play):
    """Headless system Chrome. Any recent Chromium gives the same page."""
    return play.chromium.launch(channel="chrome", args=["--force-color-profile=srgb", "--allow-file-access-from-files"])


def prepare(lang):
    out = ROOT / ".cache" / "art" / f"see-{lang}"
    out.mkdir(parents=True, exist_ok=True)
    with sync_playwright() as play:
        chrome = browser(play)
        page = chrome.new_page(viewport={"width": 360, "height": 224}, device_scale_factor=DOTS)
        page.goto((ROOT / "film/ui/launch.html").as_uri() + f"?lang={lang}")
        page.evaluate("document.fonts.ready")
        parts = page.evaluate("parts()")
        page.screenshot(path=out / "whole.png", omit_background=True)
        for part in parts:
            page.evaluate("id => only(id)", part["id"])
            box = {"x": part["x"], "y": part["y"], "width": part["w"], "height": part["h"]}
            page.screenshot(path=out / f"{part['id']}.png", clip=box, omit_background=True)
        chrome.close()
    (out / "parts.json").write_text(json.dumps(parts, ensure_ascii=False, indent=1), "utf-8")


if __name__ == "__main__":
    for lang in sys.argv[1:] or plan.LANGUAGES:
        prepare(lang)
        print("see", lang, "ready")
