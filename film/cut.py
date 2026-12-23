"""The final cut: every frame graded, titled and written to a file.

    python film/cut.py zh                 1080p60 for the web
    python film/cut.py zh --uhd           2160p60, HEVC with 10 bits
    python film/cut.py zh --proof         a quick look at the motion proofs
    python film/cut.py zh --still 3420    one frame of the film as a PNG

Scenes are rendered at 1440 lines. Type is drawn at the size of the output,
so titles stay razor sharp in both versions.
"""

import argparse
from concurrent.futures import ProcessPoolExecutor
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


def picture(frame, lang, width, height, proof=False):
    """One finished frame as display values from 0 to 1."""
    shot, local = where(frame)
    img = grade.develop(tone.read(source(shot, lang, local, proof)), shot, local)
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


def _job(args):
    frame, lang, width, height, bits, proof = args
    cv2.setNumThreads(1)
    return planes(picture(frame, lang, width, height, proof), bits, frame)


def export(lang, out, width, height, codec, options, bits=8, proof=False, frames=None, workers=20):
    frames = range(plan.TOTAL) if frames is None else frames
    missing = [f for f in frames if not source(*_place(f, lang), proof).exists()]
    if missing:
        raise SystemExit(f"{lang}: {len(missing)} frames are not rendered yet, first {source(*_place(missing[0], lang), proof)}")
    titles.warm(lang, {where(f)[0] for f in frames})
    out.parent.mkdir(parents=True, exist_ok=True)
    rate = plan.FPS
    with av.open(str(out), "w", options={"movflags": "+faststart"}) as box, ProcessPoolExecutor(workers) as pool:
        video = box.add_stream(codec, rate=rate, options=options)
        video.width, video.height = width, height
        video.pix_fmt = "yuv420p" if bits == 8 else "yuv420p10le"
        video.time_base = Fraction(1, rate)
        video.codec_context.color_range = 1
        video.codec_context.colorspace = video.codec_context.color_primaries = video.codec_context.color_trc = 1
        if codec == "libx265":
            video.codec_context.codec_tag = "hvc1"
        sound, sample_rate = sf.read(CACHE / "audio" / f"{lang}.wav", dtype="float32")
        first = frames[0]
        sound = sound[round(first / rate * sample_rate) : round((frames[-1] + 1) / rate * sample_rate)]
        audio = box.add_stream("aac", rate=sample_rate, options={"b": "320k"})
        audio.layout = "stereo"

        for start in range(0, len(sound), 1024):
            part = av.AudioFrame.from_ndarray(np.ascontiguousarray(sound[start : start + 1024].T), "fltp", "stereo")
            part.sample_rate, part.pts, part.time_base = sample_rate, start, Fraction(1, sample_rate)
            box.mux(audio.encode(part))
        box.mux(audio.encode(None))

        jobs = ((f, lang, width, height, bits, proof) for f in frames)
        for i, parts in enumerate(pool.map(_job, jobs, chunksize=2)):
            image = av.VideoFrame(width, height, video.pix_fmt)
            for plane, data in zip(image.planes, parts):
                rows = np.frombuffer(plane, data.dtype).reshape(-1, plane.line_size // data.itemsize)
                rows[: data.shape[0], : data.shape[1]] = data
            image.pts, image.time_base = i, Fraction(1, rate)
            image.colorspace, image.color_range = 1, 1
            box.mux(video.encode(image))
        box.mux(video.encode(None))
    print(f"{out.name}: {len(frames)} frames, {out.stat().st_size / 1e6:.1f} MB", flush=True)


def _place(frame, lang):
    shot, local = where(frame)
    return shot, lang, local


if __name__ == "__main__":
    p = argparse.ArgumentParser()
    p.add_argument("lang", choices=plan.LANGUAGES)
    p.add_argument("--uhd", action="store_true")
    p.add_argument("--proof", action="store_true")
    p.add_argument("--still", type=int)
    p.add_argument("--shots", default="", help="a proof of some shots only, separated by commas")
    a = p.parse_args()
    names = {"zh": "CyberHand-给AI一双手", "en": "CyberHand-Give-AI-a-hand"}
    if a.still is not None:
        img = picture(a.still, a.lang, 3840, 2160, a.proof)
        cv2.imwrite(str(CACHE / "test" / f"still-{a.lang}-{a.still}.png"), (img[..., ::-1] * 255 + 0.5).astype(np.uint8))
    elif a.proof:
        chosen = None
        if a.shots:
            chosen = [f for s in a.shots.split(",") for f in range(plan.SHOTS[s][0], sum(plan.SHOTS[s]))]
        export(a.lang, CACHE / "proof" / f"{a.lang}{'-' + a.shots if a.shots else ''}.mp4", 1280, 720, "libx264", {"crf": "20", "preset": "veryfast"}, proof=True, frames=chosen)
    elif a.uhd:
        export(a.lang, ROOT / "release" / f"{names[a.lang]}-4k60.mp4", 3840, 2160, "libx265", {"crf": "17", "preset": "medium", "x265-params": "log-level=error"}, bits=10, workers=14)
    else:
        export(a.lang, ROOT / "release" / f"{names[a.lang]}-1080p60.mp4", 1920, 1080, "libx264", {"crf": "15", "preset": "slow", "profile": "high"})
