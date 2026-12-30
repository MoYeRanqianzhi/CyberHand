"""Read only the picture tracks of the two local CyberHand films.

Only a finished artwork and selected moving inserts survive in this cut.
The full-screen editing suite is animated from scratch. In particular no
paint-in, simulated brush or partial sail belongs in this film.
"""

from pathlib import Path
from functools import lru_cache
import json
import os
from hashlib import sha256

import av
import cv2
import numpy as np
from PIL import ImageFont

ROOT = Path(__file__).resolve().parents[1]
OLD = Path(os.environ.get("CYBERHAND_INK", ROOT.parent / "promo-video"))
NEW = Path(os.environ.get("CYBERHAND_HAND", ROOT.parent / "promo-film"))
CACHE, OUT = ROOT / ".cache", ROOT / "release"
CACHE.mkdir(exist_ok=True)
OUT.mkdir(exist_ok=True)
INK = OLD / "release" / "CyberHand-4K.mp4"
SMALL = OLD / "release" / "CyberHand.mp4"
HAND = NEW / "release" / "CyberHand-zh-1080p60.mp4"
FPS = 60
BEAT = 60 / 128
BAR = 4 * BEAT
# Concept cut, separate from the longer production storyboard. Retain
# one sample clock so three check ticks can also be a musical triplet.
CREW = 4 * BAR
EDIT = 8 * BAR
AUDIT = 12 * BAR
DEVELOP = 21 * BAR
RELEASE = 26 * BAR
WALL = 28 * BAR
END = 38 * BAR
# For a tiny background monitor, a two-second sweep on the time ruler
# will be perceived more easily than an entire four-second camera move.
W, H, STEPS = 320, 180, 64
# Position and scale define a crop *inside* each supplied shot. In
# particular the chip, art and timeline inserts don't need their titles.
SHOTS = (
    (SMALL, 25.28, .76, .52, .58, .84),
    (SMALL, 30.25, 1.15, .76, .47, .43),
    (HAND, 48.04, 2.72, .51, .48, .90),
    (HAND, 50.00, 1.76, .43, .51, .77),
)


def rehearsal():
    """Never show fabricated pages when the checker hasn't actually run."""
    index = CACHE / "last-run.txt"
    if not index.exists():
        raise FileNotFoundError("Prepare pages with python demo/rehearse.py --stills")
    take = CACHE / index.read_text(encoding="utf-8").strip()
    proof = json.loads((take / "proof.json").read_text(encoding="utf-8"))
    script = ROOT / "demo" / "check-launch.js"
    if proof["script_sha256"] != sha256(script.read_bytes()).hexdigest():
        raise RuntimeError("The page checker changed. Re-run demo/rehearse.py --stills.")
    return take, proof


@lru_cache(None)
def font(name, size, weight):
    """Load the complete CJK face. The second film subset only contains
    glyphs from that film and loses most of the new release notes."""
    paths = {"en": NEW / "assets/fonts/Inter.ttf",
             "zh": Path(os.environ.get("WINDIR", "C:/Windows")) / "Fonts/NotoSansSC-VF.ttf",
             "brand": OLD / "assets/Manrope.ttf"}
    f = ImageFont.truetype(str(paths[name]), size)
    f.set_variation_by_axes([30, weight] if name == "en" else [weight])
    return f


class Movie:
    """A random-access view keyed by presentation time, never decode order."""

    def __init__(self, path):
        self.file = av.open(str(path))
        self.stream = self.file.streams.video[0]
        self.stream.cctx.thread_count = 6
        self.stream.cctx.thread_type = "AUTO"
        self.index = -1
        self.frames = self.file.decode(self.stream)

    def frame(self, n):
        if n < self.index or n > self.index + 50:
            self.file.seek(int(n / FPS / self.stream.time_base), stream=self.stream)
            self.frames = self.file.decode(self.stream)
            self.index = -1
        while self.index < n:
            self.current = next(self.frames)
            self.index = round(self.current.time * FPS)
        if self.index != n:
            raise ValueError(f"Missing picture {n}, got {self.index}")
        return self.current

    def rgb(self, n, width, height):
        return self.frame(n).reformat(width, height, format="rgb24",
                                      src_colorspace="ITU709").to_ndarray()


def boat():
    """The unobstructed artwork under the type of the launch campaign."""
    path = CACHE / "sail.png"
    if not path.exists() or path.stat().st_mtime_ns < INK.stat().st_mtime_ns:
        m = Movie(INK)
        rgb = m.rgb(round(24.68 * FPS), 3840, 2160)
        if not cv2.imwrite(str(path), rgb[:, :, ::-1]):
            raise IOError(path)
    return cv2.imread(str(path))[:, :, ::-1].copy()


def loop_file(i):
    # Framing changes must not silently reuse art from a different brief.
    cue = (SHOTS[i][0].name, *SHOTS[i][1:], W, H, STEPS)
    return CACHE / ("movie-" + sha256(repr(cue).encode()).hexdigest()[:16] + ".npy")


def reels():
    """The tool is only used to decode asset files. No desktop is captured."""
    movies = {}
    for i, (source, t, duration, x, y, k) in enumerate(SHOTS):
        path = loop_file(i)
        if path.exists() and path.stat().st_mtime_ns >= source.stat().st_mtime_ns:
            continue
        if source not in movies:
            movies[source] = Movie(source)
        clip = movies[source]
        frames = np.empty((STEPS, H, W, 3), dtype=np.uint8)
        left, top = round((x - k / 2) * 1920), round((y - k / 2) * 1080)
        for j in range(STEPS):
            frame = clip.rgb(round((t + j / STEPS * duration) * FPS), 1920, 1080)
            cut = frame[top:top + round(k * 1080), left:left + round(k * 1920)]
            frames[j] = cv2.resize(cut, (W, H), interpolation=cv2.INTER_AREA)
        tmp = path.with_suffix(".part.npy")
        np.save(tmp, frames)
        tmp.replace(path)
        print("Moving picture", i + 1, "of", len(SHOTS), flush=True)


if __name__ == "__main__":
    boat()
    reels()
