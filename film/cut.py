"""The final cut: every frame graded, titled and written to a file.

    python film/cut.py zh                 1080p60 H.264 and 2160p60 HEVC
    python film/cut.py zh --proof         a quick look at the motion proofs
    python film/cut.py zh --still 3420    one frame of the film as a PNG

Scenes are rendered at 1440 lines. Type is drawn at the size of the output,
so titles stay razor sharp in both versions.
"""

import argparse
from collections import deque
from concurrent.futures import ProcessPoolExecutor, ThreadPoolExecutor
from fractions import Fraction
from pathlib import Path

import av
import cv2
import numpy as np
import soundfile as sf

import grade
import plan
import titles
import tone

ROOT = Path(__file__).resolve().parents[1]
CACHE = ROOT / ".cache"
RELEASE = ROOT / "release"
# Scenes without words in them are shared by both languages.
SHARED = ("macro", "paint", "prism", "agents")


def where(frame):
    """Shot and local frame at a position in the film."""
    for shot, (first, size) in plan.SHOTS.items():
        if frame < first + size:
            return shot, frame - first
    raise IndexError(frame)


def source(shot, lang, frame, proof=False):
    folder = CACHE / ("rough" if proof else "render") / f"{shot}-{'any' if shot in SHARED else lang}"
    # Proofs only have every other frame.
    return folder / f"{frame // 2 * 2 if proof else frame:04d}.exr"


def scene(frame, lang, proof=False):
    """The graded picture at the size it was rendered."""
    shot, local = where(frame)
    return grade.develop(tone.read(source(shot, lang, local, proof)), shot, local)


def picture(frame, lang, width, height, img):
    """One finished frame at output size, display values from 0 to 1."""
    shot, local = where(frame)
    if img.shape[1] != width:
        up = width > img.shape[1]
        img = cv2.resize(img, (width, height), interpolation=cv2.INTER_LANCZOS4 if up else cv2.INTER_AREA)
        if up:
            # Give back the little bite that enlarging takes away.
            img = img + 0.35 * (img - cv2.GaussianBlur(img, (0, 0), 1.1 * width / 2560))
        img = np.clip(img, 0, 1)
    page = titles.overlay(shot, lang, local, width, height)
    if page is not None:
        img = np.clip(img * (1 - page[..., 3:]) + page[..., :3], 0, 1)
    # Paper is white from the very first frame, but nobody likes a slap.
    if frame < 18:
        img = 1 - (1 - img) * (frame / 18) ** 0.8
    return img


# Rec.709, limited range.
MATRIX = np.array([[0.2126, 0.7152, 0.0722], [-0.114572, -0.385428, 0.5], [0.5, -0.454153, -0.045847]], np.float32)


def planes(img, bits, seed):
    """Y, U and V with chroma at half size. A whisper of noise, finer than
    one step of the output, keeps slow gradients from breaking into bands."""
    rng = np.random.default_rng(seed)
    grain = rng.standard_normal(img.shape[:2], np.float32)[..., None] * (0.75 / 255)
    yuv = (img + grain) @ MATRIX.T
    top = 1 << (bits - 8)
    kind = np.uint8 if bits == 8 else np.uint16
    h, w = img.shape[:2]
    small = cv2.resize(yuv[..., 1:], (w // 2, h // 2), interpolation=cv2.INTER_AREA)
    dither = lambda shape: rng.random(shape, np.float32) - 0.5
    y = np.clip((16 + 219 * yuv[..., 0]) * top + dither((h, w)) + 0.5, 16 * top, 235 * top).astype(kind)
    uv = np.clip((128 + 224 * small) * top + dither(small.shape) + 0.5, 16 * top, 240 * top).astype(kind)
    return y, np.ascontiguousarray(uv[..., 0]), np.ascontiguousarray(uv[..., 1])


class Reel:
    """One output file: a video stream, the soundtrack and their settings."""

    def __init__(self, path, width, height, codec, bits, **options):
        self.path, self.width, self.height, self.bits = path, width, height, bits
        self.codec, self.options = codec, {k.replace("_", "-"): v for k, v in options.items()}

    def open(self, sound, sample_rate):
        self.path.parent.mkdir(parents=True, exist_ok=True)
        self.box = av.open(str(self.path), "w", options={"movflags": "+faststart"})
        self.video = video = self.box.add_stream(self.codec, rate=plan.FPS, options=self.options)
        video.width, video.height = self.width, self.height
        video.pix_fmt = "yuv420p" if self.bits == 8 else "yuv420p10le"
        video.time_base = Fraction(1, plan.FPS)
        video.codec_context.color_range = 1
        video.codec_context.colorspace = video.codec_context.color_primaries = video.codec_context.color_trc = 1
        if self.codec == "libx265":
            video.codec_context.codec_tag = "hvc1"
        audio = self.box.add_stream("aac", rate=sample_rate, options={"b": "320k"})
        audio.layout = "stereo"
        for start in range(0, len(sound), 1024):
            part = av.AudioFrame.from_ndarray(np.ascontiguousarray(sound[start : start + 1024].T), "fltp", "stereo")
            part.sample_rate, part.pts, part.time_base = sample_rate, start, Fraction(1, sample_rate)
            self.box.mux(audio.encode(part))
        self.box.mux(audio.encode(None))

    def add(self, i, parts):
        image = av.VideoFrame(self.width, self.height, self.video.pix_fmt)
        for plane, data in zip(image.planes, parts):
            rows = np.frombuffer(plane, data.dtype).reshape(-1, plane.line_size // data.itemsize)
            rows[: data.shape[0], : data.shape[1]] = data
        image.pts, image.time_base = i, Fraction(1, plan.FPS)
        image.colorspace, image.color_range = 1, 1
        self.box.mux(self.video.encode(image))

    def close(self):
        self.box.mux(self.video.encode(None))
        self.box.close()


def _job(args):
    frame, lang, sizes, proof = args
    cv2.setNumThreads(1)
    img = scene(frame, lang, proof)
    return [planes(picture(frame, lang, w, h, img), bits, frame) for w, h, bits in sizes]


def export(lang, reels, proof=False, frames=None, workers=20):
    """Write several versions of the same cut in one pass."""
    frames = range(plan.TOTAL) if frames is None else frames
    lost = [f for f in frames if not source(where(f)[0], lang, where(f)[1], proof).exists()]
    if lost:
        shot, local = where(lost[0])
        raise SystemExit(f"{lang}: {len(lost)} frames are not rendered yet, first {source(shot, lang, local, proof)}")
    titles.warm(lang, {where(f)[0] for f in frames})
    sound, rate = sf.read(CACHE / "audio" / f"{lang}.wav", dtype="float32")
    sound = sound[round(frames[0] / plan.FPS * rate) : round((frames[-1] + 1) / plan.FPS * rate)]
    for reel in reels:
        reel.open(sound, rate)
    sizes = [(r.width, r.height, r.bits) for r in reels]
    jobs = ((f, lang, sizes, proof) for f in frames)
    # Every encoder has one thread of its own: frames stay in order and no
    # encoder waits for another. Only a few seconds may queue up in memory.
    writers = [ThreadPoolExecutor(1) for _ in reels]
    waiting = deque()
    with ProcessPoolExecutor(workers) as pool:
        for i, versions in enumerate(ahead(pool, _job, jobs, 3 * workers)):
            waiting.append([w.submit(r.add, i, v) for w, r, v in zip(writers, reels, versions)])
            while len(waiting) > 60:
                for done in waiting.popleft():
                    done.result()
    for group in waiting:
        for done in group:
            done.result()
    for reel in reels:
        reel.close()
        print(f"{reel.path.name}: {len(frames)} frames, {reel.path.stat().st_size / 1e6:.1f} MB", flush=True)


def ahead(pool, work, jobs, depth):
    """Results in order, with a bounded number of jobs in flight."""
    flight = deque()
    for job in jobs:
        flight.append(pool.submit(work, job))
        if len(flight) >= depth:
            yield flight.popleft().result()
    while flight:
        yield flight.popleft().result()


def versions(lang, folder=RELEASE, workers=20):
    hd = Reel(folder / f"CyberHand-{lang}-1080p60.mp4", 1920, 1080, "libx264", 8, crf="15", preset="slow", profile="high")
    uhd = Reel(folder / f"CyberHand-{lang}-4k60.mp4", 3840, 2160, "libx265", 10, crf="17", preset="medium", x265_params="log-level=error")
    return hd, uhd


if __name__ == "__main__":
    p = argparse.ArgumentParser()
    p.add_argument("lang", choices=plan.LANGUAGES)
    p.add_argument("--proof", action="store_true")
    p.add_argument("--still", type=int)
    p.add_argument("--shots", default="", help="only these shots, separated by commas, into .cache/proof")
    a = p.parse_args()
    chosen = [f for s in a.shots.split(",") for f in range(plan.SHOTS[s][0], sum(plan.SHOTS[s]))] if a.shots else None
    if a.still is not None:
        img = picture(a.still, a.lang, 3840, 2160, scene(a.still, a.lang, a.proof))
        cv2.imwrite(str(CACHE / "test" / f"still-{a.lang}-{a.still}.png"), (img[..., ::-1] * 255 + 0.5).astype(np.uint8))
    elif a.proof:
        name = f"{a.lang}{'-' + a.shots if a.shots else ''}.mp4"
        export(a.lang, [Reel(CACHE / "proof" / name, 1280, 720, "libx264", 8, crf="20", preset="veryfast")], True, chosen)
    else:
        export(a.lang, versions(a.lang, CACHE / "proof" if a.shots else RELEASE), False, chosen)
