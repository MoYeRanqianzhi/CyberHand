"""The 60 Hz editorial clock of All Hands.

The preparatory cut is deliberately left intact in launch/. Reuse its
camera, select optical negatives and on-screen Rust code, while keeping the
new sources, GPU inputs, frame numbers, audio and receipts separate. Every
bar at 144 bpm contains exactly 100 pictures and 80,000 stereo samples.
"""
from pathlib import Path
import sys

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
sys.path.insert(1, str(ROOT/"launch"))
from continuity import (EDITOR_REV, PRODUCT, URL, INK, HAND, OPTICS, choose,
                        mix, clamp, ramp, ease, window, key, arc, read)

CACHE = ROOT/".cache"/"hands"
NATIVE = CACHE/("native-"+EDITOR_REV[:7])
OUT = ROOT/"release"
FPS, RATE, BEAT, BAR = 60, 48000, 25, 100
FRAMES = 76*BAR
SAMPLES = FRAMES*RATE//FPS
BEATS = FRAMES//BEAT
TITLE = {"zh":"一起动手", "en":"All Hands"}
REEL = {
    "open":0, "paint":100, "water":250, "cut":900,
    "show":1700, "read":1850, "voice":2050, "sync":2275, "eight":2800,
    "guide":3050, "desk":3175, "burst":3550, "stage":3775,
    "buy":3950, "run":4100, "crawl":4250, "compare":4450,
    "quote":4675, "two":4850, "models":5000, "build":5425,
    "macro":5575, "rust":5700, "made":6150, "release":6325,
    "wall":6600, "end":FRAMES
}
ORDER = list(REEL)
REELS = {a:(REEL[a],REEL[b]) for a,b in zip(ORDER,ORDER[1:])}
assert all(lo<hi and lo%BEAT == 0 for lo,hi in REELS.values())
EDITOR = {name:(REEL[name],150) for name in ("paint","show","buy","build")}
assert all(start + count == REELS[name][1] for name,(start,count) in EDITOR.items())


def master_frame(lang,n):
    return CACHE/"frames"/lang/f"{n:05}.png"


def film_camera():
    # The native method in the shared camera consumes a mapping of take
    # names to frame offsets. Switch only its local lookup, leaving the
    # previous cut's own time base available for the Rust photography.
    import camera
    camera.NATIVE = NATIVE
    camera.EDITOR = EDITOR
    return camera.Camera


def current(n):
    return next(k for k,(a,b) in REELS.items() if a<=n<b)
