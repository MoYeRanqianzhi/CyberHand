"""Watch the finished files the way a strict editor would.

    python film/check.py release/*.mp4

Decodes every frame and every sample. Fails on a wrong length, size, frame
rate or color tag, on frames that are black or stuck, on loudness outside
the target, and on moments where sound and picture have to meet.
"""

from fractions import Fraction
from pathlib import Path
import sys

import av
import cv2
import numpy as np
import pyloudnorm
from scipy import signal

import plan
from prep import crew

ROOT = Path(__file__).resolve().parents[1]


def at(shot, frame):
    return (plan.SHOTS[shot][0] + frame) / plan.FPS


# Contacts that must be heard within a frame and a half of being seen.
CONTACTS = {
    "the click that wakes the cursor": at("page", 360),
    "the pressed word": at("click", 30),
    "Alt": at("ask", 24),
    "X": at("ask", 30),
    "the first Esc": at("esc", crew.PRESSES[0]),
    "the second Esc": at("esc", crew.PRESSES[1]),
    "the finished card": at("done", 120),
    "the sealed file": at("craft", 315),
    "the last tap": at("end", 420),
}


def picture(path):
    """Frame count, mean levels and the change from frame to frame."""
    small, last, level, change = [], None, [], []
    with av.open(str(path)) as box:
        video = box.streams.video[0]
        video.codec_context.thread_type = "AUTO"
        coder = video.codec_context
        facts = dict(size=(coder.width, coder.height), rate=video.average_rate, codec=coder.name, format=coder.pix_fmt)
        tags = None
        times = []
        for frame in box.decode(video):
            tags = tags or (int(frame.colorspace), int(frame.color_range), int(video.codec_context.color_primaries), int(video.codec_context.color_trc))
            times.append(frame.pts * video.time_base)
            y = np.frombuffer(frame.planes[0], np.uint8 if "10" not in frame.format.name else np.uint16).reshape(frame.height, -1)[:: frame.height // 90, :]
            y = y[:, :: max(1, y.shape[1] // 160)].astype(np.float32) / (4 if "10" in frame.format.name else 1)
            level.append(y.mean())
            change.append(0 if last is None else np.abs(y - last).mean())
            last = y
            if len(times) % 60 == 1:
                small.append(cv2.resize(frame.to_ndarray(format="bgr24"), (320, 180), interpolation=cv2.INTER_AREA))
    steps = {b - a for a, b in zip(times, times[1:])}
    return facts | dict(tags=tags, count=len(times), steps=steps), np.array(level), np.array(change), small


def held(change):
    """The longest run of frames that repeat the one before. While nobody
    moves on the opening page, an encoder may well repeat one or two."""
    same = np.concatenate([[0], change[1:] < 1e-3, [0]]).astype(int)
    edges = np.flatnonzero(np.diff(same))
    return int((edges[1::2] - edges[::2]).max(initial=0))


def sound(path):
    with av.open(str(path)) as box:
        audio = box.streams.audio[0]
        rate = audio.codec_context.rate
        x = np.concatenate([f.to_ndarray() for f in box.decode(audio)], 1).T
    return x[: plan.TOTAL * rate // plan.FPS], rate


def onset(x, rate, when, reach=0.09):
    """Seconds between `when` and the closest sharp attack around it."""
    y = signal.sosfilt(signal.butter(2, 1500, "highpass", fs=rate, output="sos"), x.sum(1))
    a = int((when - reach) * rate)
    part = np.abs(y[a : a + int(2 * reach * rate)])
    n = int(0.0015 * rate)
    env = np.convolve(part, np.ones(n) / n, "same")
    rise = env[n:] - env[:-n]
    sharp = np.flatnonzero(rise > 0.5 * rise.max())
    late = (sharp + n / 2) / rate - reach
    return late[np.abs(late).argmin()]


def check(path):
    print(path.name)
    facts, level, change, small = picture(path)
    x, rate = sound(path)
    whole = pyloudnorm.Meter(rate).integrated_loudness(x)
    peak = 20 * np.log10(np.abs(signal.resample_poly(x, 4, 1, axis=0)).max())
    stop = at("esc", crew.STOP)
    rms = lambda a, b: 20 * np.log10(np.sqrt((x[int(a * rate) : int(b * rate)] ** 2).mean()) + 1e-9)
    before, after = rms(stop - 0.5, stop - 0.05), rms(stop + 0.45, stop + 0.95)
    print(f"  {facts['size'][0]}x{facts['size'][1]} {facts['codec']} {facts['format']}, {facts['count']} frames, {whole:.1f} LUFS, {peak:.2f} dBTP, {path.stat().st_size / 1e6:.0f} MB")
    print(f"  Esc: {before:.1f} dB before, {after:.1f} dB half a second later")
    tests = {
        "length": facts["count"] == plan.TOTAL,
        "constant frame rate": facts["rate"] == plan.FPS and facts["steps"] == {Fraction(1, plan.FPS)},
        "Rec.709, limited range": facts["tags"] == (1, 1, 1, 1),
        "sound as long as the picture": abs(len(x) / rate - plan.TOTAL / plan.FPS) < 0.03,
        "loudness": -14.6 < whole < -13.4,
        "true peak": peak < -1.0,
        "no black frames": level.min() > 16.5,
        "no stuck frames": held(change) < 4,
        "silence after Esc": after < before - 14,
    }
    for name, when in CONTACTS.items():
        late = onset(x, rate, when)
        tests[f"{name} heard {late * 1000:+.0f} ms"] = abs(late) < 0.026
    for name, good in tests.items():
        print(f"  {'ok  ' if good else 'FAIL'} {name}")
    while len(small) % 10:
        small.append(small[0] * 0)
    sheet = np.vstack([np.hstack(small[i : i + 10]) for i in range(0, len(small), 10)])
    out = ROOT / ".cache" / "review" / f"{path.stem}.jpg"
    out.parent.mkdir(parents=True, exist_ok=True)
    cv2.imencode(".jpg", sheet, [cv2.IMWRITE_JPEG_QUALITY, 88])[1].tofile(str(out))
    return all(tests.values())


if __name__ == "__main__":
    results = [check(Path(p)) for p in sys.argv[1:]]
    raise SystemExit(0 if all(results) else 1)
