"""From nothing to two finished films.

    python film/make.py              everything that is missing
    python film/make.py --check      only watch the finished files

Scenes without words are filmed once and shared. Frames, traced light and
artwork stay in .cache, so a second run continues where the first stopped.
After changing a scene, delete its folder in .cache/render first.
"""

import argparse
from pathlib import Path
import subprocess
import sys

import cut
import plan

ROOT = Path(__file__).resolve().parents[1]


def run(script, *args):
    print(">", script, *args, flush=True)
    subprocess.run([sys.executable, str(ROOT / "film" / script), *map(str, args)], check=True)


if __name__ == "__main__":
    p = argparse.ArgumentParser()
    p.add_argument("--check", action="store_true")
    a = p.parse_args()
    if not a.check:
        run("model.py")
        run("env.py")
        for shot in cut.SHARED:
            run("shoot.py", shot, "any")
        for lang in plan.LANGUAGES:
            for shot in plan.SHOTS:
                if shot not in cut.SHARED:
                    run("shoot.py", shot, lang)
            run("score.py", lang)
            run("cut.py", lang)
            run("cut.py", lang, "--uhd")
        run("cover.py")
    run("check.py", *sorted(cut.RELEASE.glob("CyberHand-*.mp4")))
