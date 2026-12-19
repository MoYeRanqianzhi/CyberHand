"""Decode a delivery file, check the presentation clock and print proofs.

The frame differences are inspection cues, not a pass/fail score for the
art. Rapid camera moves and a nearly still closing card are intentional.
"""

import argparse
from fractions import Fraction
from pathlib import Path
import subprocess

import av
import numpy as np
import cv2
from PIL import Image, ImageDraw

CACHE = Path(__file__).resolve().parents[1] / ".cache" / "proofs"
CACHE.mkdir(exist_ok=True, parents=True)

# Early and late exposures, then both sides of the key visual cuts.
PROOF = [
    0.45,
    1.31,
    2.89,
    3.63,
    4.73,
    5.12,
    6.36,
    7.82,
    8.46,
    8.92,
    9.78,
    11.6,
    12.86,
    13.43,
    14.51,
    15.42,
    17.76,
    18.89,
    19.93,
    21.14,
    22.84,
    23.62,
    24.71,
    25.39,
    26.04,
    26.71,
    27.4,
    27.73,
    28.48,
    29.38,
    30.47,
    31.77,
    32.38,
    33.29,
    34.65,
    35.33,
    35.78,
    36.82,
    38.61,
    39.22,
    39.82,
    40.91,
    41.48,
    42.18,
    42.9,
    43.78,
    44.3,
    45.0,
    45.84,
    46.38,
    47.76,
    48.8,
    49.81,
    51.28,
    52.53,
    53.97,
    55.15,
    55.67,
    56.62,
    58.67,
    59.58,
]
CUTS = [4.8, 13.2, 16.8, 19.2, 24.8, 35.6, 41.6, 46.4]


def check(path):
    out = CACHE / path.stem
    out.mkdir(exist_ok=True)
    targets = {round(t * 60) for t in PROOF}
    for t in CUTS:
        targets.update(round(t * 60) + k for k in [-6, -1, 0, 6])
    differences = []
    means = []
    previous = None
    with av.open(str(path)) as movie:
        stream = movie.streams.video[0]
        audio = movie.streams.audio[0]
        stream.thread_type = "FRAME"
        stream.thread_count = 5
        size = stream.width, stream.height
        if size not in [(1920, 1080), (3840, 2160)]:
            raise ValueError(f"Unexpected delivery dimensions {size}")
        codecs = stream.codec_context.name, stream.pix_fmt, audio.codec_context.name
        if codecs != ("h264", "yuv420p", "aac"):
            raise ValueError(f"Unexpected stream formats {codecs}")
        # FFmpeg uses value 1 for the BT.709 matrix, primaries and transfer
        # function and for video (limited) range. Unspecified tags can make
        # two identical streams look quite different on the same screen.
        tags = stream.colorspace, stream.color_primaries, stream.color_trc, stream.color_range
        if tags != (1, 1, 1, 1):
            raise ValueError(f"Expected limited-range Rec.709, found {tags}")
        if stream.average_rate != 60 or stream.frames != 3600:
            raise ValueError("Expected 3600 frames at 60 fps")
        if stream.time_base * stream.duration != 60 or audio.time_base * audio.duration != 60:
            raise ValueError("Audio and video must both run for exactly 60 seconds")
        if audio.sample_rate != 48000 or audio.channels != 2:
            raise ValueError("Expected a 48 kHz stereo soundtrack")
        for i, frame in enumerate(movie.decode(stream)):
            if frame.pts * stream.time_base != Fraction(i, 60) or frame.is_corrupt:
                raise ValueError(f"Damaged or mistimed frame {i}")
            plane = frame.planes[0]
            raw = np.frombuffer(plane, np.uint8).reshape(-1, plane.line_size)
            luma = cv2.resize(
                raw[: frame.height, : frame.width], (256, 144), interpolation=cv2.INTER_AREA
            )
            means.append(luma.mean())
            differences.append(float(cv2.absdiff(luma, previous).mean()) if i else 0.0)
            previous = luma
            if i in targets:
                pic = frame.reformat(
                    width=1280,
                    height=720,
                    format="rgb24",
                    src_colorspace="ITU709",
                    interpolation="LANCZOS",
                )
                pic.to_image().save(out / f"{i:04d}.jpg", quality=95, subsampling=0)
    if len(means) != 3600:
        raise ValueError(f"Decoded {len(means)} frames, expected 3600")
    level = np.asarray(means)
    changes = np.asarray(differences)
    unexpected = np.flatnonzero((level[15:3580] < 17.2) | (level[15:3580] > 234.95)) + 15
    if len(unexpected):
        print("Review uniform level at", unexpected.tolist())
    print(path.name, size, "Rec.709, 3600 frames at 60 Hz, stereo 48 kHz, exact 60 s", flush=True)
    print(
        "Luma range",
        np.round([level.min(), level.max()], 2),
        "still frame pairs",
        np.count_nonzero(changes[15:3580] == 0.0),
    )
    print("Largest changes", [(int(i), round(float(changes[i]), 2)) for i in np.argsort(-changes)[:15]])
    print("Edit points", [(t, round(float(changes[round(60 * t)]), 3)) for t in CUTS])
    np.save(out / "levels.npy", np.stack((level, changes)))
    for j in range(0, len(PROOF), 20):
        times = PROOF[j : j + 20]
        proof = Image.new("RGB", (4 * 416, ((len(times) + 3) // 4) * 254))
        d = ImageDraw.Draw(proof)
        for i, t in enumerate(times):
            at = round(t * 60)
            x, y = i % 4 * 416, i // 4 * 254
            with Image.open(out / f"{at:04d}.jpg") as image:
                proof.paste(image.resize((416, 234), Image.Resampling.LANCZOS), (x, y))
            d.text((x + 4, y + 235), f"{at//60:02d}s  {at%60:02d}f")
        proof.save(out / f"contact-{j//20}.jpg", quality=94, subsampling=0)
    subprocess.run(
        [
            "ffmpeg",
            "-nostdin",
            "-hide_banner",
            "-nostats",
            "-xerror",
            "-i",
            str(path),
            "-vn",
            "-af",
            "ebur128=peak=true:framelog=verbose",
            "-f",
            "null",
            "-",
        ],
        check=True,
    )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("files", nargs="+", type=Path)
    for file in parser.parse_args().files:
        check(file)
