"""Film one shot from start to finish.

    python film/shoot.py page zh              every frame at full quality
    python film/shoot.py page zh --test 8     a contact sheet of 8 frames
    python film/shoot.py page zh --rough      a small motion proof at 30 fps
    python film/shoot.py page zh --contact    where a pointer cuts through something

The steps always run in this order: artwork that Python can draw, poses for
the photon tracer, traced light, and finally the picture. Finished frames
stay on disk, so an interrupted render picks up where it stopped.
"""

import argparse
import importlib
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "film"))
import plan  # noqa: E402

CACHE = ROOT / ".cache"
# Blender rarely puts itself on the PATH, so its place can be given by hand.
BLENDER = os.environ.get("BLENDER") or shutil.which("blender")
KEEP = re.compile(r"FRAME|SHOT|Error|Traceback|File \"")


def blender(*args, quiet=False):
    if not BLENDER:
        raise SystemExit("Blender is not on the PATH. Set BLENDER to the full path of blender.exe.")
    cmd = [BLENDER, "-b", "--factory-startup", "--python-exit-code", "1", "--python", str(ROOT / "film/stage/run.py"), "--", *map(str, args)]
    with subprocess.Popen(cmd, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, encoding="utf-8", errors="replace") as job:
        for text in job.stdout:
            if KEEP.search(text) and "HIP" not in text and not (quiet and "FRAME" in text):
                print(text.rstrip(), flush=True)
    if job.returncode:
        raise SystemExit(f"Blender stopped with code {job.returncode}")


def ready(shot, lang, frames=None):
    """Everything the camera needs before the first frame."""
    if (ROOT / "film" / "prep" / f"{shot}.py").exists():
        importlib.import_module(f"prep.{shot}").prepare(lang)
    source = (ROOT / "film" / "stage" / f"{shot}.py").read_text("utf-8")
    if "anchors" in source or "caustics(" in source:
        blender(shot, lang, "--dump")
    if "caustics(" in source:
        import caustic

        folder = CACHE / "caustic" / f"{shot}-{lang}"
        chosen = None if frames is None else sorted({0, *frames})
        for rig in sorted(folder.glob("*.npz")):
            caustic.sequence(folder, rig.stem, chosen)


if __name__ == "__main__":
    p = argparse.ArgumentParser()
    p.add_argument("shot", choices=plan.SHOTS)
    p.add_argument("lang")
    p.add_argument("--test", type=int, default=0, help="number of evenly spaced stills")
    p.add_argument("--at", default="", help="exact frames for a test, separated by commas")
    p.add_argument("--rough", action="store_true")
    p.add_argument("--scale", type=int, default=50)
    p.add_argument("--columns", type=int, default=2)
    p.add_argument("--ready", action="store_true", help="skip preparation")
    p.add_argument("--contact", action="store_true", help="list every place where glass sinks into something solid")
    a = p.parse_args()
    length = plan.SHOTS[a.shot][1]
    if a.contact:
        blender(a.shot, a.lang, "--contact")
    elif a.test or a.at:
        frames = [int(x) for x in a.at.split(",")] if a.at else [round((i + 0.5) * length / a.test) for i in range(a.test)]
        if not a.ready:
            ready(a.shot, a.lang, frames)
        out = CACHE / "test" / f"{a.shot}-{a.lang}"
        shutil.rmtree(out, ignore_errors=True)
        blender(a.shot, a.lang, "--frames", ",".join(map(str, frames)) + ",", "--scale", a.scale, "--out", out)
        import grade

        grade.sheet([out / f"{f:04d}.exr" for f in frames], a.shot, out.with_suffix(".jpg"), a.columns, 1920 // a.columns)
    elif a.rough:
        if not a.ready:
            ready(a.shot, a.lang)
        out = CACHE / "rough" / f"{a.shot}-{a.lang}"
        shutil.rmtree(out, ignore_errors=True)
        blender(a.shot, a.lang, "--frames", f"0:{length}:2", "--scale", 25, "--samples", 20, "--out", out, quiet=True)
    else:
        if not a.ready:
            ready(a.shot, a.lang)
        blender(a.shot, a.lang, quiet=True)
